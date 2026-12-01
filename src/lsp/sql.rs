//! Pure SQL context analysis for `gridpnt lsp`: finds referenced tables,
//! aliases, CTEs, completion context, and the identifier under the cursor.
//!
//! This module does no I/O and deliberately uses a tolerant lexer rather than a
//! full SQL parser, so completion still works on half-typed statements.
//!
//! `lexer` is the lossless lexer behind the syntax tree, and `service` the
//! SQL language service built on both.

pub mod lexer;
pub mod service;

/// A CTE defined in the current statement (`WITH name AS (SELECT ...)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cte {
    pub name: String,
    pub columns: Vec<String>,
}

/// One table or view referenced after `FROM` or `JOIN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRef {
    pub path: Vec<String>,
    pub alias: Option<String>,
}

/// Everything the current SQL statement tells us about names in scope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatementScope {
    pub ctes: Vec<Cte>,
    pub tables: Vec<TableRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AliasTarget<'a> {
    Table(&'a [String]),
    Cte(&'a Cte),
}

impl StatementScope {
    /// Look up `name` as a table alias, CTE name, or unqualified table name in
    /// this statement (case-insensitive, matching SQL identifier rules).
    pub fn resolve(&self, name: &str) -> Option<AliasTarget<'_>> {
        // Explicit table aliases take priority (e.g. `FROM orders o`).
        for table in &self.tables {
            if let Some(alias) = &table.alias
                && alias.eq_ignore_ascii_case(name)
            {
                return self.resolve_table_path(&table.path);
            }
        }
        // Unaliased (or referenced by bare name) tables.
        for table in &self.tables {
            if table.path.last().is_some_and(|last| last.eq_ignore_ascii_case(name)) {
                return self.resolve_table_path(&table.path);
            }
        }
        // CTE defined in this statement even if not yet in a FROM clause.
        self.ctes
            .iter()
            .find(|cte| cte.name.eq_ignore_ascii_case(name))
            .map(AliasTarget::Cte)
    }

    fn resolve_table_path<'a>(&'a self, path: &'a [String]) -> Option<AliasTarget<'a>> {
        if let [single] = path
            && let Some(cte) = self.ctes.iter().find(|c| c.name.eq_ignore_ascii_case(single))
        {
            return Some(AliasTarget::Cte(cte));
        }
        Some(AliasTarget::Table(path))
    }
}

/// What the user is completing at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionContext {
    /// After one or more dots: `chain.prefix<cursor>` (e.g. `o.` or `main.sales.ord`).
    Qualified { chain: Vec<String>, prefix: String },
    /// After `FROM` or `JOIN`: completing a table, view, catalog, or CTE.
    Table { prefix: String },
    /// General expression/column context (SELECT, WHERE, ON, etc.).
    Column { prefix: String },
}

/// The identifier under the cursor for `textDocument/hover`, together with any
/// dot-separated qualifier chain before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverTarget {
    pub chain: Vec<String>,
    pub word: String,
}

/// Slice `text` to the single semicolon-delimited statement containing `cursor`,
/// returning `(statement_slice, cursor_offset_within_slice)`.
pub fn current_statement(text: &str, cursor: usize) -> (&str, usize) {
    let cursor = cursor.min(text.len());
    let mut stmt_start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        let next = bytes.get(i + 1).copied();
        if b == b'-' && next == Some(b'-') {
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
        } else if b == b'/' && next == Some(b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if matches!(b, b'\'' | b'"' | b'`') {
            i = skip_quoted_bytes(bytes, i);
        } else if b == b';' {
            if i >= cursor {
                return (&text[stmt_start..i], cursor.saturating_sub(stmt_start));
            }
            stmt_start = i + 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    (&text[stmt_start..], cursor.saturating_sub(stmt_start))
}

fn skip_quoted_bytes(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if bytes.get(i + 1) == Some(&quote) {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// Extract CTEs, referenced tables, and aliases from one SQL statement.
pub fn analyse_statement(stmt: &str) -> StatementScope {
    let tokens = tokenize(stmt);
    let ctes = extract_ctes(&tokens);
    let tables = extract_tables(&tokens);
    StatementScope { ctes, tables }
}

/// Determine what is being completed at `cursor` (byte offset within `stmt`).
pub fn completion_context(stmt: &str, cursor: usize) -> CompletionContext {
    let cursor = cursor.min(stmt.len());
    let before = &stmt[..cursor];
    let tokens = tokenize(before);

    // Check if the cursor sits inside or immediately after an identifier.
    let ends_with_ident = tokens
        .last()
        .is_some_and(|tok| tok.end == cursor && matches!(tok.kind, TokKind::Ident { .. }));

    let (prefix, before_prefix) = if ends_with_ident {
        let last = tokens.last().unwrap();
        let text = match &last.kind {
            TokKind::Ident { text, .. } => text.clone(),
            _ => String::new(),
        };
        (text, &tokens[..tokens.len() - 1])
    } else {
        (String::new(), tokens.as_slice())
    };

    // Walk backward across `ident . ident .` immediately preceding the prefix.
    if before_prefix.last().is_some_and(|t| t.kind == TokKind::Dot) {
        let mut chain = Vec::new();
        let mut idx = before_prefix.len();
        while idx >= 2 && before_prefix[idx - 1].kind == TokKind::Dot {
            if let TokKind::Ident { text, .. } = &before_prefix[idx - 2].kind {
                chain.push(text.clone());
                idx -= 2;
            } else {
                break;
            }
        }
        chain.reverse();
        if !chain.is_empty() {
            return CompletionContext::Qualified { chain, prefix };
        }
    }

    // Check if the previous keyword opens a table position (`FROM` or `JOIN`).
    if let Some(last) = before_prefix.last()
        && is_keyword(last, &["FROM", "JOIN"])
    {
        return CompletionContext::Table { prefix };
    }

    CompletionContext::Column { prefix }
}

/// Find the identifier (and any preceding dot chain) under `cursor` for hover.
pub fn hover_target(stmt: &str, cursor: usize) -> Option<HoverTarget> {
    let cursor = cursor.min(stmt.len());
    let tokens = tokenize(stmt);

    // Match the identifier covering `cursor` (or touching it at the end).
    let pos = tokens
        .iter()
        .position(|t| matches!(t.kind, TokKind::Ident { .. }) && t.start <= cursor && cursor <= t.end)?;
    let TokKind::Ident { text: word, .. } = &tokens[pos].kind else {
        return None;
    };

    // Walk backward across `. ident` segments before `pos` to capture qualifiers
    // (`main.sales.orders` hovered at `orders` -> chain = ["main", "sales"], word = "orders").
    let mut chain = Vec::new();
    let mut idx = pos;
    while idx >= 2 && tokens[idx - 1].kind == TokKind::Dot {
        if let TokKind::Ident { text, .. } = &tokens[idx - 2].kind {
            chain.push(text.clone());
            idx -= 2;
        } else {
            break;
        }
    }
    chain.reverse();
    Some(HoverTarget {
        chain,
        word: word.clone(),
    })
}

/// The function call the cursor is inside, for signature help: its name
/// and which argument the cursor is on, counting from 0.
pub fn call_at(stmt: &str, cursor: usize) -> Option<(String, usize)> {
    let tokens = tokenize(&stmt[..cursor.min(stmt.len())]);
    let mut depth = 0usize;
    let mut commas = 0usize;
    for (i, token) in tokens.iter().enumerate().rev() {
        match token.kind {
            TokKind::CloseParen => depth += 1,
            TokKind::OpenParen if depth > 0 => depth -= 1,
            TokKind::OpenParen => {
                return match i.checked_sub(1).and_then(|before| tokens.get(before)) {
                    Some(Tok {
                        kind: TokKind::Ident { text, quoted: false },
                        ..
                    }) => Some((text.clone(), commas)),
                    _ => None,
                };
            }
            TokKind::Comma if depth == 0 => commas += 1,
            _ => {}
        }
    }
    None
}

/// The name under the cursor when it is called, as in `count(`.
pub fn called_name_at(stmt: &str, cursor: usize) -> Option<String> {
    let tokens = tokenize(stmt);
    let at = tokens
        .iter()
        .position(|t| matches!(t.kind, TokKind::Ident { quoted: false, .. }) && t.start <= cursor && cursor <= t.end)?;
    match (&tokens[at].kind, tokens.get(at + 1).map(|t| &t.kind)) {
        (TokKind::Ident { text, .. }, Some(TokKind::OpenParen)) => Some(text.clone()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Tolerant SQL tokenizer (for LSP context only, separate from `guard`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Ident { text: String, quoted: bool },
    Dot,
    Comma,
    OpenParen,
    CloseParen,
    Other,
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    start: usize,
    end: usize,
}

fn tokenize(sql: &str) -> Vec<Tok> {
    let mut tokens = Vec::new();
    let bytes = sql.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        let next = bytes.get(i + 1).copied();

        if b.is_ascii_whitespace() {
            i += 1;
        } else if b == b'-' && next == Some(b'-') {
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
        } else if b == b'/' && next == Some(b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if b == b'\'' {
            let end = skip_quoted_bytes(bytes, i);
            tokens.push(Tok {
                kind: TokKind::Other,
                start: i,
                end,
            });
            i = end;
        } else if b == b'"' || b == b'`' {
            let start = i;
            let (text, end) = read_quoted_ident(sql, start);
            tokens.push(Tok {
                kind: TokKind::Ident { text, quoted: true },
                start,
                end,
            });
            i = end;
        } else if b == b'.' {
            tokens.push(Tok {
                kind: TokKind::Dot,
                start: i,
                end: i + 1,
            });
            i += 1;
        } else if b == b',' {
            tokens.push(Tok {
                kind: TokKind::Comma,
                start: i,
                end: i + 1,
            });
            i += 1;
        } else if b == b'(' {
            tokens.push(Tok {
                kind: TokKind::OpenParen,
                start: i,
                end: i + 1,
            });
            i += 1;
        } else if b == b')' {
            tokens.push(Tok {
                kind: TokKind::CloseParen,
                start: i,
                end: i + 1,
            });
            i += 1;
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(Tok {
                kind: TokKind::Ident {
                    text: sql[start..i].to_string(),
                    quoted: false,
                },
                start,
                end: i,
            });
        } else {
            // Advance one UTF-8 scalar value cleanly.
            let ch = sql[i..].chars().next().unwrap();
            let end = i + ch.len_utf8();
            tokens.push(Tok {
                kind: TokKind::Other,
                start: i,
                end,
            });
            i = end;
        }
    }
    tokens
}

fn read_quoted_ident(sql: &str, start: usize) -> (String, usize) {
    let quote = sql.as_bytes()[start] as char;
    let mut text = String::new();
    let mut chars = sql[start + 1..].char_indices();
    while let Some((rel, ch)) = chars.next() {
        if ch == quote {
            if sql[start + 1 + rel + ch.len_utf8()..].starts_with(quote) {
                text.push(quote);
                chars.next();
            } else {
                return (text, start + 1 + rel + ch.len_utf8());
            }
        } else {
            text.push(ch);
        }
    }
    (text, sql.len())
}

fn is_keyword(tok: &Tok, words: &[&str]) -> bool {
    matches!(&tok.kind, TokKind::Ident { text, quoted: false } if words.iter().any(|w| text.eq_ignore_ascii_case(w)))
}

/// Keywords that can legally follow a table name and therefore must NOT be
/// treated as an implicit table alias.
const CLAUSE_KEYWORDS: &[&str] = &[
    "WHERE",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "OUTER",
    "CROSS",
    "NATURAL",
    "SEMI",
    "ANTI",
    "ON",
    "USING",
    "GROUP",
    "ORDER",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "FETCH",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "WINDOW",
    "QUALIFY",
    "SET",
    "VALUES",
    "SELECT",
    "FROM",
    "WITH",
    "LATERAL",
    "PIVOT",
    "UNPIVOT",
    "TABLESAMPLE",
    "CLUSTER",
    "DISTRIBUTE",
    "SORT",
    "FOR",
    "INTO",
    "WHEN",
    "AND",
    "OR",
    "AS",
];

fn extract_tables(tokens: &[Tok]) -> Vec<TableRef> {
    let mut tables = Vec::new();
    let mut i = 0;

    while i < tokens.len() {
        if is_keyword(&tokens[i], &["FROM", "JOIN"]) {
            let is_from = is_keyword(&tokens[i], &["FROM"]);
            i += 1;
            loop {
                // Skip subqueries (`FROM (SELECT ...)`) — their inner FROM will still be visited.
                if tokens.get(i).is_some_and(|t| t.kind == TokKind::OpenParen) {
                    break;
                }
                let Some((path, next_i)) = read_dotted_path(tokens, i) else {
                    break;
                };
                i = next_i;
                let (alias, after_alias) = read_optional_alias(tokens, i);
                i = after_alias;
                tables.push(TableRef { path, alias });

                if is_from && tokens.get(i).is_some_and(|t| t.kind == TokKind::Comma) {
                    i += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        i += 1;
    }
    tables
}

fn read_dotted_path(tokens: &[Tok], mut i: usize) -> Option<(Vec<String>, usize)> {
    let TokKind::Ident { text, .. } = &tokens.get(i)?.kind else {
        return None;
    };
    if is_keyword(&tokens[i], CLAUSE_KEYWORDS) {
        return None;
    }
    let mut parts = vec![text.clone()];
    i += 1;
    while i + 1 < tokens.len() && tokens[i].kind == TokKind::Dot {
        if let TokKind::Ident { text, .. } = &tokens[i + 1].kind {
            parts.push(text.clone());
            i += 2;
        } else {
            break;
        }
    }
    Some((parts, i))
}

fn read_optional_alias(tokens: &[Tok], i: usize) -> (Option<String>, usize) {
    let Some(next) = tokens.get(i) else {
        return (None, i);
    };
    if is_keyword(next, &["AS"]) {
        if let Some(Tok {
            kind: TokKind::Ident { text, .. },
            ..
        }) = tokens.get(i + 1)
        {
            return (Some(text.clone()), i + 2);
        }
        return (None, i + 1);
    }
    if let TokKind::Ident { text, quoted } = &next.kind
        && (*quoted || !is_keyword(next, CLAUSE_KEYWORDS))
    {
        return (Some(text.clone()), i + 1);
    }
    (None, i)
}

/// Extract `WITH name [(cols)] AS (SELECT ...)` CTE definitions at depth 0.
fn extract_ctes(tokens: &[Tok]) -> Vec<Cte> {
    let mut ctes = Vec::new();
    let mut i = 0;
    if !tokens.first().is_some_and(|t| is_keyword(t, &["WITH"])) {
        return ctes;
    }
    i += 1;
    if tokens.get(i).is_some_and(|t| is_keyword(t, &["RECURSIVE"])) {
        i += 1;
    }

    while i < tokens.len() {
        let Some(Tok {
            kind: TokKind::Ident { text: name, .. },
            ..
        }) = tokens.get(i)
        else {
            break;
        };
        let name = name.clone();
        i += 1;

        // Optional explicit CTE column list: `WITH c(a, b) AS (...)`
        let mut explicit_cols = Vec::new();
        if tokens.get(i).is_some_and(|t| t.kind == TokKind::OpenParen) {
            i += 1;
            while i < tokens.len() && tokens[i].kind != TokKind::CloseParen {
                if let TokKind::Ident { text, .. } = &tokens[i].kind {
                    explicit_cols.push(text.clone());
                }
                i += 1;
            }
            if tokens.get(i).is_some_and(|t| t.kind == TokKind::CloseParen) {
                i += 1;
            }
        }

        if !tokens.get(i).is_some_and(|t| is_keyword(t, &["AS"])) {
            break;
        }
        i += 1;
        // Skip optional `MATERIALIZED` / `NOT MATERIALIZED`.
        if tokens.get(i).is_some_and(|t| is_keyword(t, &["NOT"])) {
            i += 1;
        }
        if tokens.get(i).is_some_and(|t| is_keyword(t, &["MATERIALIZED"])) {
            i += 1;
        }
        if !tokens.get(i).is_some_and(|t| t.kind == TokKind::OpenParen) {
            break;
        }
        let body_start = i + 1;
        let body_end = matching_close_paren(tokens, i);
        let columns = if !explicit_cols.is_empty() {
            explicit_cols
        } else {
            extract_select_columns(&tokens[body_start..body_end])
        };
        ctes.push(Cte { name, columns });

        i = (body_end + 1).min(tokens.len());
        if tokens.get(i).is_some_and(|t| t.kind == TokKind::Comma) {
            i += 1;
        } else {
            break;
        }
    }
    ctes
}

fn matching_close_paren(tokens: &[Tok], open_idx: usize) -> usize {
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok.kind {
            TokKind::OpenParen => depth += 1,
            TokKind::CloseParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return idx;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

/// Extract projected output column names from a CTE's `SELECT ... FROM` list.
fn extract_select_columns(body: &[Tok]) -> Vec<String> {
    let mut i = 0;
    if !body.first().is_some_and(|t| is_keyword(t, &["SELECT"])) {
        return Vec::new();
    }
    i += 1;
    if body.get(i).is_some_and(|t| is_keyword(t, &["DISTINCT", "ALL"])) {
        i += 1;
    }

    let mut cols = Vec::new();
    let mut depth = 0usize;
    let mut item_start = i;

    while i <= body.len() {
        let at_end = i == body.len() || (depth == 0 && is_keyword(&body[i], &["FROM", "WHERE", "UNION"]));
        let at_comma = !at_end && depth == 0 && body[i].kind == TokKind::Comma;

        if at_end || at_comma {
            if let Some(col_name) = projected_name(&body[item_start..i]) {
                cols.push(col_name);
            }
            if at_end {
                break;
            }
            item_start = i + 1;
        } else {
            match body[i].kind {
                TokKind::OpenParen => depth += 1,
                TokKind::CloseParen => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
    }
    cols
}

fn projected_name(expr: &[Tok]) -> Option<String> {
    let last = expr.last()?;
    // Either `expr AS alias`, `expr alias`, `t.col`, or bare `col` — in all
    // cases the output column name is the final identifier if it's not a clause keyword.
    if let TokKind::Ident { text, quoted } = &last.kind
        && (*quoted || !is_keyword(last, CLAUSE_KEYWORDS))
    {
        return Some(text.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_statement_isolates_statements_around_semicolons() {
        let doc = "SELECT a FROM first_t f;\nSELECT ';' FROM second_t s WHERE s.x = 1;";
        let cursor = doc.find("s.x").unwrap() + 2;
        let (stmt, rel) = current_statement(doc, cursor);
        assert!(stmt.contains("second_t"));
        assert!(!stmt.contains("first_t"));
        assert_eq!(&stmt[rel - 2..rel + 1], "s.x");
    }

    #[test]
    fn extracts_three_part_tables_aliases_joins_and_ctes() {
        let sql = "\
            WITH recent AS (
                SELECT o.id, o.amount AS total_amt, count(*) AS cnt
                FROM main.sales.orders o
                LEFT JOIN `main`.`my schema`.`odd``cust` AS c ON o.cid = c.id
            )
            SELECT r.total_amt FROM recent r WHERE r.id > 0";
        let scope = analyse_statement(sql);
        assert_eq!(scope.ctes.len(), 1);
        assert_eq!(scope.ctes[0].name, "recent");
        assert_eq!(scope.ctes[0].columns, ["id", "total_amt", "cnt"]);

        assert_eq!(scope.tables.len(), 3);
        assert_eq!(scope.tables[0].path, ["main", "sales", "orders"]);
        assert_eq!(scope.tables[0].alias.as_deref(), Some("o"));
        assert_eq!(scope.tables[1].path, ["main", "my schema", "odd`cust"]);
        assert_eq!(scope.tables[1].alias.as_deref(), Some("c"));

        assert_eq!(
            scope.resolve("o"),
            Some(AliasTarget::Table(&[
                "main".to_string(),
                "sales".to_string(),
                "orders".to_string()
            ]))
        );
        assert!(matches!(scope.resolve("r"), Some(AliasTarget::Cte(c)) if c.name == "recent"));
    }

    #[test]
    fn extracts_comma_joined_tables_and_aliases() {
        let scope = analyse_statement("SELECT c.email FROM orders o, customers c WHERE o.cid = c.id");
        assert_eq!(scope.tables.len(), 2);
        assert_eq!(scope.tables[0].path, ["orders"]);
        assert_eq!(scope.tables[0].alias.as_deref(), Some("o"));
        assert_eq!(scope.tables[1].path, ["customers"]);
        assert_eq!(scope.tables[1].alias.as_deref(), Some("c"));
        assert_eq!(scope.resolve("c"), Some(AliasTarget::Table(&["customers".to_string()])));
    }

    #[test]
    fn clause_keywords_after_table_are_not_treated_as_aliases() {
        let scope = analyse_statement("SELECT * FROM people WHERE age > 10");
        assert_eq!(scope.tables.len(), 1);
        assert_eq!(scope.tables[0].path, ["people"]);
        assert_eq!(scope.tables[0].alias, None);
    }

    #[test]
    fn detects_qualified_table_and_column_completion_contexts() {
        assert_eq!(
            completion_context("SELECT o.", 9),
            CompletionContext::Qualified {
                chain: vec!["o".into()],
                prefix: String::new(),
            }
        );
        assert_eq!(
            completion_context("SELECT * FROM main.sales.ord", 28),
            CompletionContext::Qualified {
                chain: vec!["main".into(), "sales".into()],
                prefix: "ord".into(),
            }
        );
        assert_eq!(
            completion_context("SELECT * FROM peo", 17),
            CompletionContext::Table { prefix: "peo".into() }
        );
        assert_eq!(
            completion_context("SELECT * FROM ", 14),
            CompletionContext::Table { prefix: String::new() }
        );
        assert_eq!(
            completion_context("SELECT n_na FROM nation", 11),
            CompletionContext::Column { prefix: "n_na".into() }
        );
    }

    #[test]
    fn finds_hover_target_with_qualifier_chain() {
        let sql = "SELECT o.total FROM main.sales.orders o";
        assert_eq!(
            hover_target(sql, sql.find("total").unwrap() + 2),
            Some(HoverTarget {
                chain: vec!["o".into()],
                word: "total".into(),
            })
        );
        assert_eq!(
            hover_target(sql, sql.find("orders").unwrap() + 1),
            Some(HoverTarget {
                chain: vec!["main".into(), "sales".into()],
                word: "orders".into(),
            })
        );
    }

    #[test]
    fn calls_are_found_for_signature_help() {
        assert_eq!(call_at("SELECT round(a, ", 16), Some(("round".into(), 1)));
        assert_eq!(call_at("SELECT f(g(1, 2), ", 18), Some(("f".into(), 1)));
        // Only a name before `(` makes a call; the service then looks it up,
        // so a keyword such as `IN (` finds no function.
        assert_eq!(call_at("SELECT 1 + (2, ", 15), None);
        assert_eq!(call_at("SELECT 1", 8), None);
        assert_eq!(called_name_at("SELECT count(*) FROM t", 9).as_deref(), Some("count"));
        assert_eq!(called_name_at("SELECT count FROM t", 9), None);
    }
}
