//! Grammar forms several SQL-like dialects share: durations written as a
//! number and a unit (`5m`, `1h30m`), bracketed arguments of a clause
//! (`INTERVAL(10m)`, `FILL(PREV)`), and option lists (`OPTION(a=1)`).
//!
//! A duration is lexed as one word (the profile's `digit_words`), since
//! `1h` is one token to QuestDB, TDengine, InfluxQL and CQL; it is read
//! here as a number.

use crate::lsp::sql::grammar::expr;
use crate::lsp::sql::lexer;
use crate::lsp::sql::parser::P;
use crate::lsp::sql::profile::Lexing;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

/// How much text `lex_with` lexes at first, after a token of the
/// dialect's own, and at most at a time once none has come for a while.
const FIRST: usize = 128;
const MOST: usize = 64 * 1024;

/// How near a chunk's end a token may not reach to be kept: the lexer
/// may have read it short where the chunk cut the text (`1e+5` cut after
/// `1e+` reads as `1`, `e` and `+`).
const MARGIN: usize = 16;

/// The shared lexer's tokens, but where `special` recognises a token of
/// the dialect's own at the start of one (a regex, a UUID, a `//`
/// comment), that token instead, and the text after it lexed afresh.
/// `special` is shown the text from there on and the significant token
/// before it, and answers the token's kind and length.
///
/// The shared lexer reads each token on its own, so text can be lexed
/// from any token's start. It reads a chunk at a time, small after a
/// token of the dialect's own and doubling while none comes, so the text
/// is lexed about once however many there are.
pub fn lex_with(
    text: &str,
    rules: &Lexing,
    special: impl Fn(&str, Option<&str>) -> Option<(SyntaxKind, usize)>,
) -> Vec<Lexeme> {
    let mut out: Vec<Lexeme> = Vec::new();
    let mut previous: Option<(usize, usize)> = None;
    let mut from = 0;
    let mut size = FIRST;
    'chunk: while from < text.len() {
        let mut end = (from + size).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        let whole = end == text.len();
        let keep_to = if whole { end } else { end - MARGIN };
        let mut at = from;
        for lexeme in lexer::lex(&text[from..end], rules) {
            if at + lexeme.len > keep_to {
                break;
            }
            let before = previous.map(|(start, len)| &text[start..start + len]);
            if !lexeme.kind.is_trivia()
                && let Some((kind, len)) = special(&text[at..], before)
                && len > 0
                && at + len <= text.len()
                && text.is_char_boundary(at + len)
            {
                out.push(Lexeme { kind, len });
                if !kind.is_trivia() {
                    previous = Some((at, len));
                }
                from = at + len;
                size = FIRST;
                continue 'chunk;
            }
            if !lexeme.kind.is_trivia() {
                previous = Some((at, lexeme.len));
            }
            out.push(lexeme);
            at += lexeme.len;
        }
        if at == from {
            // One token reaches past the margin: read more at once.
            size = size.saturating_mul(2);
            continue;
        }
        from = at;
        size = size.saturating_mul(2).min(MOST);
    }
    out
}

/// The length of a run of characters at the start of `text` that `keep`
/// accepts.
pub fn run(text: &str, keep: impl Fn(char) -> bool) -> usize {
    text.char_indices()
        .find(|&(_, c)| !keep(c))
        .map_or(text.len(), |(at, _)| at)
}

/// A word that starts with a digit (`5m`, `1h30m`, `10ms`) as a number.
pub fn duration(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !p.at(IDENT) || !p.text().starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let m = p.start();
    p.bump_as(SyntaxKind::NUMBER);
    Some(p.done(m, LITERAL))
}

/// `( expr, ... )` after a clause's keyword, as an `ARG_LIST`, so the
/// formatter writes it against the keyword (`INTERVAL(10m)`). Words in
/// `words` are read as keywords (`FILL(PREV)`), not as columns, and are
/// what completion offers in the brackets (a constant needs no list).
pub fn args(p: &mut P<'_>, words: &[&str]) {
    let m = p.start();
    if !p.expect(L_PAREN, "`(`") {
        p.done(m, ARG_LIST);
        return;
    }
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(m, ARG_LIST);
        return;
    }
    while !p.at(R_PAREN) {
        if p.at_end() {
            // At the cursor, what an argument may be.
            if p.at_cursor() && !p.at_any_kw(words) && words.is_empty() {
                expr::expr(p);
            }
            break;
        }
        if p.at_any_kw(words) {
            p.bump_kw();
        } else if expr::expr(p).is_none() {
            p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.leave();
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `,` or `)`, found {}", p.describe()), |p| {
            p.at(R_PAREN)
        });
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, ARG_LIST);
}

/// A clause of a keyword phrase and bracketed arguments, such as
/// `INTERVAL(10m, 5m)`, as a `DIALECT_CLAUSE`. False, with nothing taken,
/// when the phrase does not start here.
pub fn bracketed_clause(p: &mut P<'_>, phrase: &[&str], words: &[&str]) -> bool {
    let last = phrase.len();
    if !p.at_kws(phrase) || p.nth(last) != L_PAREN {
        return false;
    }
    let m = p.start();
    for _ in phrase {
        p.bump_kw();
    }
    args(p, words);
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `name = value, ...` inside brackets, as Pinot's `OPTION(...)` writes
/// them: names, operators and values as tokens, the brackets against the
/// keyword.
pub fn options(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    while !p.at_end() && !p.at(R_PAREN) {
        if p.at(IDENT) && (p.nth_op(1, "=") || p.nth(1) == COMMA || p.nth(1) == R_PAREN) {
            p.bump_as(IDENT);
        } else {
            p.bump_balanced();
        }
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, ARG_LIST);
}

/// `BY expr, ...` after a keyword already taken (`PARTITION BY a, b`).
pub fn by_list(p: &mut P<'_>) {
    p.expect_kw("BY");
    loop {
        if expr::expr(p).is_none() {
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::sql::dialects::profile;

    #[test]
    fn chunks_lex_as_the_whole_text_does() {
        let rules = &profile("cql").lexing;
        let mut text = String::new();
        for i in 0..3000 {
            text.push_str(&format!(
                "SELECT 1e+{i}, 'it''s', \"a b\" /* c */ -- d\n, x{i} >= 2.5e-3, $$e$$;\n"
            ));
        }
        text.push_str("'unterminated");
        assert_eq!(lex_with(&text, rules, |_, _| None), lexer::lex(&text, rules));
    }

    #[test]
    fn many_tokens_of_a_dialects_own_are_read_in_one_pass() {
        let rules = &profile("cql").lexing;
        let text = "a = @x, 1e+5 ".repeat(100_000);
        let lexemes = lex_with(&text, rules, |rest, _| {
            rest.starts_with('@').then_some((SyntaxKind::NUMBER, 2))
        });
        let own = lexemes
            .iter()
            .filter(|l| l.kind == SyntaxKind::NUMBER && l.len == 2)
            .count();
        assert_eq!(own, 100_000);
        assert_eq!(lexemes.iter().map(|l| l.len).sum::<usize>(), text.len());
    }
}
