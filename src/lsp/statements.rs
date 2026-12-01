//! Finding a document's statements, so each can be checked by its guard
//! (EDIT-007) and run on its own (EDIT-002).
//!
//! How statements are separated depends on the language (see
//! `lexical::Separator`): SQL at a `;` the guard's own lexer reads as one;
//! CQL and Cypher at `;` too, as their guards do; languages whose guards
//! refuse a `;` at blank lines; JSON languages after each value; Redis
//! commands and A1 ranges at each line.
//!
//! A statement's text is what its guard checks and what Run sends: it
//! starts at its first character that is not whitespace (comments before
//! it belong to it) and ends after its last token, keeping the line break
//! that ends a trailing line comment, since some guards read that break.

use std::ops::Range;

use super::lexical::{self, Profile, Separator};
use super::syntax::SyntaxKind;
use super::syntax::parser::Lexeme;
use crate::guard::{self, QueryLanguage};

/// The byte ranges of the statements in `text`, in order, reading from
/// `from` on (past a directive line).
pub fn split(text: &str, language: QueryLanguage, from: usize) -> Vec<Range<usize>> {
    let from = from.min(text.len());
    let profile = lexical::profile(language);
    match profile.separator {
        Separator::SqlSemicolon => split_sql(text, from),
        Separator::Line => split_lines(text, from),
        Separator::JsonOrSql => split_json_or_sql(text, from),
        _ => {
            let lexemes = Located::scan(text, from, profile);
            match profile.separator {
                Separator::Semicolon => split_semicolons(text, &lexemes),
                Separator::JsonValue => split_json(text, &lexemes),
                separator => split_blank_lines(text, &lexemes, separator),
            }
        }
    }
}

/// A lexeme with where it starts in the document.
#[derive(Debug, Clone, Copy)]
struct Located {
    kind: SyntaxKind,
    start: usize,
    end: usize,
}

impl Located {
    fn scan(text: &str, from: usize, profile: &Profile) -> Vec<Located> {
        let mut at = from;
        lexical::scan(&text[from..], profile)
            .into_iter()
            .map(|Lexeme { kind, len }| {
                let located = Located {
                    kind,
                    start: at,
                    end: at + len,
                };
                at += len;
                located
            })
            .collect()
    }

    fn is_space(&self) -> bool {
        self.kind == SyntaxKind::WHITESPACE
    }

    /// Whitespace holding an empty line.
    fn is_blank_line(&self, text: &str) -> bool {
        self.is_space() && text[self.start..self.end].matches('\n').count() >= 2
    }

    fn is_significant(&self) -> bool {
        !self.kind.is_trivia()
    }
}

/// The statement made of `lexemes`: from the first that is not whitespace
/// to the end of the last, plus the line break after a trailing line
/// comment.
fn statement(text: &str, lexemes: &[Located]) -> Option<Range<usize>> {
    let first = lexemes.iter().position(|l| !l.is_space())?;
    let last = lexemes.iter().rposition(|l| !l.is_space())?;
    let mut end = lexemes[last].end;
    if lexemes[last].kind == SyntaxKind::LINE_COMMENT {
        end = after_line_break(text, end);
    }
    Some(lexemes[first].start..end)
}

fn after_line_break(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    if rest.starts_with("\r\n") {
        at + 2
    } else if rest.starts_with('\n') {
        at + 1
    } else {
        at
    }
}

/// `range` without whitespace at either end, keeping the line break after
/// a trailing line comment; `None` when nothing is left.
fn tighten(text: &str, range: Range<usize>, profile: &Profile) -> Option<Range<usize>> {
    let lexemes = Located::scan(&text[..range.end], range.start, profile);
    statement(text, &lexemes).map(|r| r.start..r.end.min(range.end))
}

/// SQL, split by the guard's own lexer (`guard::pieces`). The usual quoting
/// rules propose each stretch up to a `;`, and the guard reads only that
/// stretch: it splits it further at any `;` it finds there, and where it
/// refuses something (text databases read differently, such as a `#`
/// comment) the rest of the stretch is one statement, which the guard then
/// refuses for the same reason. Wherever the guard and the usual rules
/// would disagree on where a string or comment ends, the guard refuses, so
/// no `;` it would read differently ends a stretch unnoticed. Reading
/// stretch by stretch keeps this linear in the document's length.
fn split_sql(text: &str, from: usize) -> Vec<Range<usize>> {
    let profile = lexical::profile(QueryLanguage::Sql);
    let mut out = Vec::new();
    let mut at = from;
    while at < text.len() {
        let end = next_semicolon(text, at, profile);
        let found = guard::pieces(&text[at..end]);
        for piece in found.pieces.iter().filter(|piece| piece.has_tokens) {
            out.extend(tighten(text, at + piece.span.start..at + piece.span.end, profile));
        }
        if let Some(refused) = found.refused {
            out.extend(tighten(text, at + refused.piece_start..end, profile));
        }
        at = end + 1;
    }
    out
}

/// Where the next `;` outside strings and comments is, by `profile`, or
/// the end of the text.
fn next_semicolon(text: &str, from: usize, profile: &Profile) -> usize {
    let mut at = from;
    while at < text.len() {
        let next = lexical::lexeme(&text[at..], profile);
        if next.kind == SyntaxKind::SEPARATOR {
            return at;
        }
        at += next.len;
    }
    text.len()
}

fn split_semicolons(text: &str, lexemes: &[Located]) -> Vec<Range<usize>> {
    lexemes
        .split(|l| l.kind == SyntaxKind::SEPARATOR)
        .filter(|chunk| chunk.iter().any(Located::is_significant))
        .filter_map(|chunk| statement(text, chunk))
        .collect()
}

/// Blank-line separated statements. Comments standing alone between blank
/// lines belong to the statement after them (or, at the end, the one
/// before), so a header such as `# range 1h` stays with its query.
///
/// Where brackets matter (SPARQL's braces, MongoDB's shell commands), a
/// bracket opened and never closed would join every statement after it
/// into one while the user types it. So a blank line before what can only
/// start a new statement ends the statement even inside a bracket, which
/// is then the statement's syntax error, and the next one starts afresh.
/// (The guard reads each statement's text, so this changes none of its
/// own rules.)
fn split_blank_lines(text: &str, lexemes: &[Located], separator: Separator) -> Vec<Range<usize>> {
    let mut chunks: Vec<&[Located]> = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (i, lexeme) in lexemes.iter().enumerate() {
        match lexeme.kind {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => depth = depth.saturating_sub(1),
            _ => {}
        }
        let ends_here = match separator {
            Separator::BlankLineOutsideBraces => {
                lexeme.is_blank_line(text) && (depth == 0 || starts_sparql_query(text, &lexemes[i + 1..]))
            }
            Separator::BlankLineOrNewCommand => {
                lexeme.is_blank_line(text)
                    || (depth == 0
                        && lexeme.is_space()
                        && text[lexeme.start..lexeme.end].contains('\n')
                        && starts_command(text, &lexemes[i + 1..]))
            }
            _ => lexeme.is_blank_line(text),
        };
        if ends_here {
            chunks.push(&lexemes[start..i]);
            start = i + 1;
            depth = 0;
        }
    }
    chunks.push(&lexemes[start..]);

    // Join each chunk that cannot stand alone to the one after it.
    let mut out = Vec::new();
    let mut pending: Option<Range<usize>> = None;
    for chunk in chunks {
        let Some(range) = statement(text, chunk) else { continue };
        let range = match pending.take() {
            Some(earlier) => earlier.start..range.end,
            None => range,
        };
        if stands_alone(text, chunk, separator) {
            out.push(range);
        } else {
            pending = Some(range);
        }
    }
    if let Some(trailing) = pending {
        match out.last_mut() {
            Some(last) => last.end = trailing.end,
            None if lexemes.iter().any(Located::is_significant) => out.push(trailing),
            None => {}
        }
    }
    out
}

/// Whether a chunk is a statement of its own rather than comments, or a
/// SPARQL prologue, that lead into the next one.
fn stands_alone(text: &str, chunk: &[Located], separator: Separator) -> bool {
    let mut words = chunk.iter().filter(|l| l.is_significant());
    let Some(first) = words.next() else {
        return false;
    };
    if separator != Separator::BlankLineOutsideBraces {
        return true;
    }
    let word = |l: &Located| text[l.start..l.end].to_ascii_uppercase();
    let prologue = matches!(word(first).as_str(), "PREFIX" | "BASE");
    !prologue
        || chunk
            .iter()
            .any(|l| matches!(word(l).as_str(), "SELECT" | "ASK" | "CONSTRUCT" | "DESCRIBE"))
}

/// Whether `rest`, after comments, starts a new SPARQL query, which no
/// brace can hold: a `PREFIX`, `BASE`, `ASK`, `CONSTRUCT` or `DESCRIBE`, or a
/// `SELECT` at the start of its line (a subquery's is indented, as the
/// formatter writes it).
fn starts_sparql_query(text: &str, rest: &[Located]) -> bool {
    let Some(first) = rest.iter().find(|l| l.is_significant()) else {
        return false;
    };
    let word = text[first.start..first.end].to_ascii_uppercase();
    let at_line_start = text[..first.start].ends_with('\n');
    match word.as_str() {
        "PREFIX" | "BASE" | "ASK" | "CONSTRUCT" | "DESCRIBE" => true,
        "SELECT" => at_line_start,
        _ => false,
    }
}

/// Whether `rest` starts a new MongoDB shell command: `db.` or `{`.
fn starts_command(text: &str, rest: &[Located]) -> bool {
    match rest {
        [first, ..] if first.kind == SyntaxKind::OPEN_BRACKET => text[first.start..].starts_with('{'),
        [first, second, ..] if first.kind == SyntaxKind::WORD => {
            &text[first.start..first.end] == "db" && &text[second.start..second.end] == "."
        }
        _ => false,
    }
}

/// One JSON value per statement, together with anything after it on the
/// line where it ends; text that does not start a value runs to the end of
/// its line.
fn split_json(text: &str, lexemes: &[Located]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lexemes.len() {
        if lexemes[i].is_space() {
            i += 1;
            continue;
        }
        let start = i;
        let mut depth = 0usize;
        let mut closed = lexemes[i].kind != SyntaxKind::OPEN_BRACKET;
        while i < lexemes.len() {
            let lexeme = lexemes[i];
            if closed && lexeme.is_space() && text[lexeme.start..lexeme.end].contains('\n') {
                break;
            }
            match lexeme.kind {
                SyntaxKind::OPEN_BRACKET => depth += 1,
                SyntaxKind::CLOSE_BRACKET => {
                    depth = depth.saturating_sub(1);
                    closed |= depth == 0;
                }
                _ => {}
            }
            i += 1;
        }
        out.extend(statement(text, &lexemes[start..i]));
    }
    out
}

/// Solr takes a JSON request or SQL: a statement that starts with `{` is
/// one JSON value, anything else SQL up to its `;`.
fn split_json_or_sql(text: &str, from: usize) -> Vec<Range<usize>> {
    let json = lexical::profile(QueryLanguage::Mango);
    let mut out = Vec::new();
    let mut at = from;
    while at < text.len() {
        let rest = &text[at..];
        let skipped = rest.len() - rest.trim_start_matches([' ', '\t', '\n', '\r']).len();
        at += skipped;
        if at >= text.len() {
            break;
        }
        if text[at..].starts_with('{') {
            let lexemes = Located::scan(text, at, json);
            let Some(first) = split_json(text, &lexemes).into_iter().next() else {
                break;
            };
            at = first.end;
            out.push(first);
        } else {
            // SQL up to its `;`, split as any SQL is.
            let end = next_semicolon(text, at, lexical::profile(QueryLanguage::Sql));
            out.extend(split_sql(&text[..end], at));
            at = end + 1;
        }
    }
    out
}

/// Each line that holds something, without the spaces and tabs around it.
fn split_lines(text: &str, from: usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = from;
    for line in text[from..].split_inclusive('\n') {
        let end = start + line.len();
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').filter(|_| line.ends_with('\n')).unwrap_or(body);
        let trimmed_start = body.len() - body.trim_start_matches([' ', '\t']).len();
        let trimmed = body.trim_matches([' ', '\t']);
        if !trimmed.is_empty() {
            out.push(start + trimmed_start..start + trimmed_start + trimmed.len());
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(text: &str, language: QueryLanguage) -> Vec<&str> {
        split(text, language, 0).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn sql_splits_where_the_guard_does() {
        let doc = "SELECT ';' AS a;\n-- next\nSELECT 2 -- tail\n;\n\n  ;  -- only a comment\n";
        assert_eq!(
            texts(doc, QueryLanguage::Sql),
            ["SELECT ';' AS a", "-- next\nSELECT 2 -- tail\n"]
        );
    }

    #[test]
    fn sql_the_guard_refuses_is_its_own_statement_and_the_rest_still_splits() {
        let doc = "SELECT 1;\nSELECT 'a\\'; SELECT 2;\nSELECT 3 # x\n;\nSELECT 4";
        assert_eq!(
            texts(doc, QueryLanguage::Sql),
            ["SELECT 1", "SELECT 'a\\'", "SELECT 2", "SELECT 3 # x", "SELECT 4"]
        );
    }

    #[test]
    fn blank_lines_separate_and_lone_comments_join_the_next_statement() {
        let doc = "# range 1h\n\nrate(x[5m])\n\n\n# about b\nb\n\n# trailing\n";
        assert_eq!(
            texts(doc, QueryLanguage::PromQl),
            ["# range 1h\n\nrate(x[5m])", "# about b\nb\n\n# trailing\n"]
        );
        // A blank line inside a multi-line string does not split.
        let kql = "print ```a\n\nb```\n\nT | take 1";
        assert_eq!(texts(kql, QueryLanguage::Kql), ["print ```a\n\nb```", "T | take 1"]);
    }

    #[test]
    fn sparql_keeps_its_prologue_and_braces_together() {
        let doc = "PREFIX ex: <http://ex/>\n\nSELECT ?s WHERE {\n\n  ?s ?p ?o\n}\n\nASK { ?s ?p ?o }";
        assert_eq!(
            texts(doc, QueryLanguage::Sparql),
            [
                "PREFIX ex: <http://ex/>\n\nSELECT ?s WHERE {\n\n  ?s ?p ?o\n}",
                "ASK { ?s ?p ?o }"
            ]
        );
    }

    #[test]
    fn an_unclosed_bracket_ends_at_a_blank_line_before_a_new_statement() {
        // A `{` typed in one SPARQL query leaves the next ones alone.
        let doc = "SELECT ?s WHERE {\n\nSELECT ?t WHERE { ?t ?p ?o }\n\nPREFIX ex: <http://ex/>\nASK { ?s ?p ?o }";
        assert_eq!(
            texts(doc, QueryLanguage::Sparql),
            [
                "SELECT ?s WHERE {",
                "SELECT ?t WHERE { ?t ?p ?o }",
                "PREFIX ex: <http://ex/>\nASK { ?s ?p ?o }"
            ]
        );
        // A subquery after a blank line, inside its braces, stays.
        let doc = "SELECT ?s WHERE {\n\n  { SELECT ?s WHERE { ?s ?p ?o } }\n\n  SELECT ?x WHERE { ?x ?p ?o }\n}";
        assert_eq!(texts(doc, QueryLanguage::Sparql), [doc]);
        // In MongoDB's shell form, a statement that never closed its
        // bracket stops counting at the blank line.
        let doc = "db.a.find({\n\ndb.b.find({})\ndb.c.find({})";
        assert_eq!(
            texts(doc, QueryLanguage::Mql),
            ["db.a.find({", "db.b.find({})", "db.c.find({})"]
        );
    }

    #[test]
    fn json_values_and_shell_commands_each_make_a_statement() {
        let doc = "{\"a\": 1,\n \"b\": {}}\n{\"c\": 2} junk\n\n[1]";
        assert_eq!(
            texts(doc, QueryLanguage::Mango),
            ["{\"a\": 1,\n \"b\": {}}", "{\"c\": 2} junk", "[1]"]
        );
        let shell = "db.a.find({\n  x: 1\n})\n  .limit(5)\ndb.b.find({})";
        assert_eq!(
            texts(shell, QueryLanguage::Mql),
            ["db.a.find({\n  x: 1\n})\n  .limit(5)", "db.b.find({})"]
        );
    }

    #[test]
    fn semicolon_languages_drop_comment_only_pieces() {
        let doc = "MATCH (n) RETURN n; // done\n// only\n;RETURN 1";
        assert_eq!(texts(doc, QueryLanguage::Cypher), ["MATCH (n) RETURN n", "RETURN 1"]);
    }

    #[test]
    fn lines_are_statements_for_redis_and_a1() {
        let doc = "GET a\r\n  HGETALL h  \n\n\rX";
        assert_eq!(texts(doc, QueryLanguage::Redis), ["GET a", "HGETALL h", "\rX"]);
    }

    #[test]
    fn solr_reads_json_and_sql_in_one_document() {
        let doc = "{\"query\": \"*:*\"}\nSELECT id FROM c;\n{\"query\": \"a\"}";
        assert_eq!(
            texts(doc, QueryLanguage::Solr),
            ["{\"query\": \"*:*\"}", "SELECT id FROM c", "{\"query\": \"a\"}"]
        );
    }

    #[test]
    fn reading_starts_after_the_directive_line() {
        let doc = "-- gridpnt: dialect=postgres\nSELECT 1";
        let from = doc.find('\n').unwrap() + 1;
        let found: Vec<&str> = split(doc, QueryLanguage::Sql, from)
            .into_iter()
            .map(|r| &doc[r])
            .collect();
        assert_eq!(found, ["SELECT 1"]);
    }
}
