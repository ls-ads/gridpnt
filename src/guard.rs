//! The guard: decides what kind of statement a piece of SQL is, so that
//! read-only mode can refuse everything that is not a plain read.
//! (SAFE-002, SAFE-003)
//!
//! This module is pure: text in, verdict out. It never touches a database.
//!
//! It is deliberately not a SQL parser. It is a small lexer that understands
//! just enough (comments, strings, quoted names) to find the real keywords,
//! plus a classifier that looks at those keywords.
//!
//! Two rules shape every choice in here:
//!
//! 1. **Fail closed.** Anything the guard does not recognise is `Unknown`,
//!    and `Unknown` never runs in read-only mode. A wrongly refused query is
//!    an annoyance; a wrongly allowed one is an incident.
//! 2. **Refuse what dialects disagree on.** Databases differ on how strings
//!    and comments end (backslash escapes, nested comments, `[x]`, `$$`).
//!    If two databases could read the same text differently, an attacker can
//!    hide a statement in the difference, so the guard refuses the text
//!    rather than guessing.
//!
//! The guard is one layer. Backends add their own (a read-only connection),
//! and least-privilege credentials are the real guarantee.
//!
//! Other query languages have classifiers of their own, in submodules, that
//! follow the same two rules (D-032).

#[cfg(not(target_arch = "wasm32"))]
pub mod a1;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod aql;
#[cfg(not(target_arch = "wasm32"))]
pub mod azuretable;
#[cfg(not(target_arch = "wasm32"))]
mod cql;
#[cfg(not(target_arch = "wasm32"))]
mod cypher;
#[cfg(not(target_arch = "wasm32"))]
mod esql;
#[cfg(not(target_arch = "wasm32"))]
pub mod etcd;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod firestore;
#[cfg(not(target_arch = "wasm32"))]
mod influxql;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod json;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod kql;
#[cfg(not(target_arch = "wasm32"))]
pub mod logql;
#[cfg(not(target_arch = "wasm32"))]
pub mod logs;
#[cfg(not(target_arch = "wasm32"))]
mod logs_insights;
#[cfg(not(target_arch = "wasm32"))]
pub mod logsql;
#[cfg(not(target_arch = "wasm32"))]
pub mod mango;
#[cfg(not(target_arch = "wasm32"))]
pub mod meilisearch;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod mql;
#[cfg(not(target_arch = "wasm32"))]
mod partiql;
#[cfg(not(target_arch = "wasm32"))]
pub mod promql;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod redis;
#[cfg(not(target_arch = "wasm32"))]
pub mod rtdb;
#[cfg(not(target_arch = "wasm32"))]
pub mod solr;
#[cfg(not(target_arch = "wasm32"))]
pub mod soql;
#[cfg(not(target_arch = "wasm32"))]
pub mod sparql;
#[cfg(not(target_arch = "wasm32"))]
pub mod spl;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod surrealql;
#[cfg(not(target_arch = "wasm32"))]
pub mod vector;

/// What a piece of SQL would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Only reads data. The one kind allowed in read-only mode.
    Read,
    /// Changes rows.
    Write,
    /// Changes structure or permissions.
    Ddl,
    /// Changes the session, a transaction, or database settings.
    Session,
    /// More than one statement was given.
    Multiple,
    /// Nothing but whitespace and comments.
    Empty,
    /// Not recognised, or ambiguous. Always refused.
    Unknown,
}

/// The guard's answer for one input, with a human-readable reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub kind: Kind,
    pub reason: String,
    /// True when a `Write` statement is an `UPDATE` or `DELETE` with no
    /// top-level `WHERE` clause (so it would affect every row). (SAFE-006)
    pub missing_where: bool,
}

impl Verdict {
    fn new(kind: Kind, reason: impl Into<String>) -> Self {
        Verdict {
            kind,
            reason: reason.into(),
            missing_where: false,
        }
    }

    /// Read-only mode runs reads and nothing else.
    pub fn allowed_read_only(&self) -> bool {
        self.kind == Kind::Read
    }

    /// Write-enabled mode permits confirmed single-statement `Write` and `Ddl`
    /// statements in addition to reads (still refusing multi-statement,
    /// session, empty, and unknown input). (SAFE-003, SAFE-006)
    pub fn is_confirmed_write(&self) -> bool {
        matches!(self.kind, Kind::Write | Kind::Ddl)
    }
}

/// The query language a backend speaks. Each language has its own
/// classifier, so a non-SQL engine never loosens the SQL rules. (D-032)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryLanguage {
    Sql,
    Cql,
    EsQl,
    Cypher,
    Mql,
    Redis,
    /// DynamoDB's PartiQL. (DB-022)
    PartiQl,
    /// Kusto Query Language, for Azure Data Explorer and Fabric Eventhouse. (DB-024)
    Kql,
    /// gridpnt's read-only structured query for Firestore. (DB-025)
    Firestore,
    /// InfluxDB's InfluxQL. (DB-031)
    InfluxQl,
    /// Prometheus's PromQL, also spoken by VictoriaMetrics. (DB-033)
    PromQl,
    /// SurrealDB's SurrealQL. (DB-035)
    SurrealQl,
    /// ArangoDB's AQL. (DB-035)
    Aql,
    /// CouchDB's Mango query (`_find`), as one JSON object. (DB-035)
    Mango,
    /// A vector database read, as one JSON object. (DB-037)
    Vector,
    /// Grafana Loki's LogQL. (DB-044)
    LogQl,
    /// VictoriaLogs' LogsQL. (DB-044)
    LogsQl,
    /// The CloudWatch Logs Insights query language. (DB-045)
    LogsInsights,
    /// SPL, Splunk's search language. (DB-046)
    Spl,
    /// Apache Solr: SQL for its SQL handler, or a JSON request. (DB-047)
    Solr,
    /// gridpnt's read of an etcd key range, as one JSON object. (DB-052)
    Etcd,
    /// An Azure Table Storage query (an OData filter, the properties to
    /// return and a row count), as one JSON object. (DB-052)
    AzureTable,
    /// A Meilisearch search request, as one JSON object. (DB-052)
    Meilisearch,
    /// SPARQL 1.1, the query operation only. (DB-053)
    Sparql,
    /// An A1-style cell range, for Google Sheets and Excel Online
    /// workbooks. (DB-049)
    A1,
    /// Salesforce's SOQL. (DB-049)
    Soql,
    /// A Firebase Realtime Database read, as one JSON object. (DB-051)
    Rtdb,
}

/// Classify `text` written in `language`. A language without a classifier
/// of its own is refused outright, so nothing ever runs unchecked. (D-032)
#[cfg(not(target_arch = "wasm32"))]
pub fn classify_in(language: QueryLanguage, text: &str) -> Verdict {
    match language {
        QueryLanguage::Sql => classify(text),
        QueryLanguage::EsQl => esql::classify(text),
        QueryLanguage::Cql => cql::classify(text),
        QueryLanguage::Cypher => cypher::classify(text),
        QueryLanguage::Redis => redis::classify(text),
        QueryLanguage::Mql => mql::classify(text),
        QueryLanguage::PartiQl => partiql::classify(text),
        QueryLanguage::Kql => kql::classify(text),
        QueryLanguage::Firestore => firestore::classify(text),
        QueryLanguage::InfluxQl => influxql::classify(text),
        QueryLanguage::PromQl => promql::classify(text),
        QueryLanguage::SurrealQl => surrealql::classify(text),
        QueryLanguage::Aql => aql::classify(text),
        QueryLanguage::Mango => mango::classify(text),
        QueryLanguage::Vector => vector::classify(text),
        QueryLanguage::LogQl => logql::classify(text),
        QueryLanguage::LogsQl => logsql::classify(text),
        QueryLanguage::LogsInsights => logs_insights::classify(text),
        QueryLanguage::Spl => spl::classify(text),
        QueryLanguage::Solr => solr::classify(text),
        QueryLanguage::Etcd => etcd::classify(text),
        QueryLanguage::AzureTable => azuretable::classify(text),
        QueryLanguage::Meilisearch => meilisearch::classify(text),
        QueryLanguage::Sparql => sparql::classify(text),
        QueryLanguage::A1 => a1::classify(text),
        QueryLanguage::Soql => soql::classify(text),
        QueryLanguage::Rtdb => rtdb::classify(text),
    }
}

/// Whether a SQL statement already bounds its rows with a `LIMIT` or
/// `FETCH` of its own outside any parentheses, so a backend that has to add
/// one (Solr's SQL handler has no row limit of its own) leaves it alone.
pub fn has_top_level_limit(sql: &str) -> bool {
    let Ok(tokens) = lex(sql) else { return false };
    let mut depth = 0usize;
    tokens.iter().any(|token| match token {
        Token::OpenParen => {
            depth += 1;
            false
        }
        Token::CloseParen => {
            depth = depth.saturating_sub(1);
            false
        }
        Token::Word(word) => depth == 0 && (word == "LIMIT" || word == "FETCH"),
        _ => false,
    })
}

/// The keyword a SQL statement starts with, upper case, after any opening
/// parentheses and comments; `None` when the text cannot be read. A backend
/// that adds a `LIMIT` uses it to leave alone statements that take none
/// (TDengine's `SHOW` and `DESCRIBE`).
pub fn first_keyword(sql: &str) -> Option<String> {
    let tokens = lex(sql).ok()?;
    match tokens.into_iter().find(|t| *t != Token::OpenParen)? {
        Token::Word(word) => Some(word),
        _ => None,
    }
}

/// Classify one SQL input.
pub fn classify(sql: &str) -> Verdict {
    let tokens = match lex(sql) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };

    // Split on semicolons and ignore empty pieces, so a trailing `;` is fine.
    let statements: Vec<&[Token]> = tokens
        .split(|t| *t == Token::Semicolon)
        .filter(|s| !s.is_empty())
        .collect();

    match statements.as_slice() {
        [] => Verdict::new(Kind::Empty, "nothing to run"),
        [only] => classify_statement(only),
        _ => Verdict::new(Kind::Multiple, "only one statement may be run at a time"),
    }
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A bare word (keyword or unquoted name), upper-cased.
    Word(String),
    /// A double-quoted or backtick-quoted identifier, unescaped and upper-cased.
    /// Checked only against server-filesystem function calls so ordinary quoted
    /// column names (like `"delete"`) remain harmless.
    QuotedIdent(String),
    Semicolon,
    Dot,
    OpenParen,
    CloseParen,
    /// Anything else: strings, numbers, operators. The classifier never needs
    /// to look inside these.
    Other,
}

/// Turn SQL text into tokens, dropping comments and whitespace.
/// An `Err` carries the reason the text is refused outright.
fn lex(sql: &str) -> Result<Vec<Token>, String> {
    let lexed = lex_with_offsets(sql);
    match lexed.refused {
        Some((_, reason)) => Err(reason),
        None => Ok(lexed.tokens),
    }
}

/// What `lex` reads, with where each token starts.
struct Lexed {
    tokens: Vec<Token>,
    /// The byte offset in the text where each token starts.
    starts: Vec<usize>,
    /// Where the first construct the lexer refuses starts, and why. The
    /// tokens stop there.
    refused: Option<(usize, String)>,
}

fn lex_with_offsets(text: &str) -> Lexed {
    let mut lexed = Lexed {
        tokens: Vec::new(),
        starts: Vec::new(),
        refused: None,
    };
    // Strip a leading UTF-8 BOM (common in Windows `.sql` files).
    let bom = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let sql = &text[bom..];
    // Reject NUL anywhere (including inside strings and comments), because
    // C-based SQL parsers truncate at the first NUL byte.
    if let Some(at) = sql.find('\0') {
        lexed.refused = Some((bom + at, "contains a control character".into()));
        return lexed;
    }
    let chars: Vec<char> = sql.chars().collect();
    let offsets: Vec<usize> = sql.char_indices().map(|(at, _)| bom + at).collect();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        let count = lexed.tokens.len();
        if let Err(reason) = lex_one(&chars, &mut i, &mut lexed.tokens) {
            let reason = if chars[start] == '$' && inside_cypher_call(&lexed.tokens) {
                AGE_CYPHER.to_string()
            } else {
                reason
            };
            lexed.refused = Some((offsets[start], reason));
            break;
        }
        // Each step adds at most one token.
        if lexed.tokens.len() > count {
            lexed.starts.push(offsets[start]);
        }
    }
    lexed
}

/// Why a dollar quote inside Apache AGE's `cypher(...)` is refused. AGE
/// takes Cypher only as a dollar-quoted string, so the refusal names what
/// the person tried rather than the quoting. The guard allows nothing more
/// for it. (DB-040)
const AGE_CYPHER: &str =
    "gridpnt runs Apache AGE for browsing and plain SQL only, and does not run cypher() graph queries";

/// Whether the tokens read so far end inside an open `cypher(` call of the
/// current statement.
fn inside_cypher_call(tokens: &[Token]) -> bool {
    let statement = match tokens.iter().rposition(|t| *t == Token::Semicolon) {
        Some(at) => &tokens[at + 1..],
        None => tokens,
    };
    let Some(call) = statement
        .windows(2)
        .rposition(|pair| matches!(&pair[0], Token::Word(w) if w == "CYPHER") && pair[1] == Token::OpenParen)
    else {
        return false;
    };
    let mut depth = 0i64;
    for token in &statement[call + 1..] {
        match token {
            Token::OpenParen => depth += 1,
            Token::CloseParen => depth -= 1,
            _ => {}
        }
    }
    depth > 0
}

/// Read what starts at `chars[*i]`, move `*i` past it, and add its token to
/// `tokens` (whitespace and comments add none).
fn lex_one(chars: &[char], i: &mut usize, tokens: &mut Vec<Token>) -> Result<(), String> {
    let c = chars[*i];
    let next = chars.get(*i + 1).copied();

    if c.is_whitespace() {
        *i += 1;
    } else if c.is_control() {
        return Err("contains a control character".into());
    } else if c == '-' && next == Some('-') {
        // MySQL only treats `--` as a comment when followed by ASCII
        // whitespace (or end of input). Refuse anything else, including
        // non-ASCII spaces such as U+00A0.
        if chars.get(*i + 2).is_some_and(|after| !after.is_ascii_whitespace()) {
            return Err("'--' without following ASCII whitespace is read differently across databases".into());
        }
        *i = skip_line_comment(chars, *i)?;
    } else if c == '/' && next == Some('*') {
        *i = skip_block_comment(chars, *i)?;
    } else if c == '/' && next == Some('/') {
        return Err("'//' is a comment in some databases and an operator in others".into());
    } else if c == '#' {
        return Err("'#' is a comment in some databases and an operator in others".into());
    } else if c == '\'' || c == '"' || c == '`' {
        let (next_i, ident) = skip_quoted(chars, *i)?;
        *i = next_i;
        match ident {
            Some(name) => tokens.push(Token::QuotedIdent(name)),
            None => tokens.push(Token::Other),
        }
    } else if c == '[' {
        *i = skip_bracketed(chars, *i)?;
        tokens.push(Token::Other);
    } else if c == '$' {
        *i = skip_dollar(chars, *i)?;
        tokens.push(Token::Other);
    } else if c == '.' {
        tokens.push(Token::Dot);
        *i += 1;
    } else if c == ';' {
        tokens.push(Token::Semicolon);
        *i += 1;
    } else if c == '(' {
        tokens.push(Token::OpenParen);
        *i += 1;
    } else if c == ')' {
        tokens.push(Token::CloseParen);
        *i += 1;
    } else if c.is_alphabetic() || c == '_' {
        let start = *i;
        while *i < chars.len() && is_word_char(chars[*i]) {
            *i += 1;
        }
        let mut word: String = chars[start..*i].iter().collect();
        // Snowflake identifiers and `SYSTEM$*` calls embed `$` directly
        // after a word; reuse `skip_dollar` so `$tag$` dollar quotes are
        // still rejected.
        if chars.get(*i) == Some(&'$') {
            let dollar_start = *i;
            let after = skip_dollar(chars, dollar_start)?;
            if after > dollar_start + 1 {
                word.extend(&chars[dollar_start..after]);
                *i = after;
            }
        }
        let word = word.to_uppercase();
        // Firebird and Oracle read q'{...}' as one string that a lone
        // quote does not end; elsewhere `q` is a name and the strings
        // fall in different places. (DB-054)
        if chars.get(*i) == Some(&'\'') && matches!(word.as_str(), "Q" | "NQ") {
            return Err("q'...' strings are read differently across databases".into());
        }
        tokens.push(Token::Word(word));
    } else {
        tokens.push(Token::Other);
        *i += 1;
    }
    Ok(())
}

/// One stretch of SQL between semicolons, as the guard splits it. Offsets
/// are bytes into the text given to `pieces`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// From just after the previous `;` (or the start) to the next `;` (or
    /// the end), the semicolon itself left out.
    pub span: std::ops::Range<usize>,
    /// Whether anything but whitespace and comments stands in it.
    pub has_tokens: bool,
}

/// Where the guard ends one SQL statement and starts the next, so the
/// language server can find statements by the guard's own rules. (EDIT-007)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pieces {
    /// Every stretch ended by a `;` the lexer read, in order. When nothing
    /// was refused the last one runs to the end of the text.
    pub pieces: Vec<Piece>,
    /// Where the first construct the lexer refuses starts, why, and where
    /// the unfinished stretch around it began. Nothing after it was read.
    pub refused: Option<Refused>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub at: usize,
    pub reason: String,
    /// The start of the stretch the refused construct stands in.
    pub piece_start: usize,
}

/// Split `sql` where `classify` splits it.
pub fn pieces(sql: &str) -> Pieces {
    let lexed = lex_with_offsets(sql);
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut has_tokens = false;
    for (token, &at) in lexed.tokens.iter().zip(&lexed.starts) {
        if *token == Token::Semicolon {
            pieces.push(Piece {
                span: start..at,
                has_tokens,
            });
            start = at + 1;
            has_tokens = false;
        } else {
            has_tokens = true;
        }
    }
    let refused = match lexed.refused {
        Some((at, reason)) => Some(Refused {
            at,
            reason,
            piece_start: start,
        }),
        None => {
            pieces.push(Piece {
                span: start..sql.len(),
                has_tokens,
            });
            None
        }
    };
    Pieces { pieces, refused }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Skip a `--` line comment up to `\n` or `\r\n`. Refuses characters that
/// dialects disagree on as line-comment terminators or continuations:
/// - bare `\r` (not followed by `\n`): ends comments in PG/DuckDB/MSSQL, not SQLite/MySQL;
/// - U+0085, U+2028, U+2029: ignored by PG/DuckDB/MSSQL, treated as breaks elsewhere;
/// - `\` immediately before `\n` or `\r\n`: Databricks continues the comment onto the next line.
fn skip_line_comment(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 2;
    while i < chars.len() {
        match chars[i] {
            '\n' => {
                if i > start + 2 && chars[i - 1] == '\\' {
                    return Err(
                        "'--' comment ending with '\\' before a newline is read differently across databases".into(),
                    );
                }
                return Ok(i + 1);
            }
            '\r' => {
                if chars.get(i + 1) == Some(&'\n') {
                    if i > start + 2 && chars[i - 1] == '\\' {
                        return Err(
                            "'--' comment ending with '\\' before a newline is read differently across databases"
                                .into(),
                        );
                    }
                    return Ok(i + 2);
                }
                return Err("bare carriage return in '--' comment is read differently across databases".into());
            }
            '\u{0085}' | '\u{2028}' | '\u{2029}' => {
                return Err("Unicode line separator in '--' comment is read differently across databases".into());
            }
            _ => i += 1,
        }
    }
    Ok(i)
}

/// Skip a `/* ... */` comment starting at `start`. Returns the index after it.
fn skip_block_comment(chars: &[char], start: usize) -> Result<usize, String> {
    if chars.get(start + 2) == Some(&'!') {
        // MySQL runs the contents of `/*! ... */` as SQL.
        return Err("'/*!' comments are executed by some databases".into());
    }
    let mut i = start + 2;
    while i < chars.len() {
        let pair = (chars[i], chars.get(i + 1).copied());
        if pair == ('*', Some('/')) {
            return Ok(i + 2);
        }
        if pair == ('/', Some('*')) {
            // Some databases nest comments and some do not, so the comment
            // would end in different places.
            return Err("nested block comments end differently across databases".into());
        }
        i += 1;
    }
    Err("unterminated block comment".into())
}

/// Skip a string or quoted name delimited by `quote` (one of ' " `).
/// A doubled quote inside is the standard escape. Returns the index after it,
/// plus the unescaped upper-cased name for identifier quotes (`"` and `` ` ``).
fn skip_quoted(chars: &[char], start: usize) -> Result<(usize, Option<String>), String> {
    let quote = chars[start];
    let capture_ident = quote == '"' || quote == '`';
    let mut ident = String::new();
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == '\\' && chars.get(i + 1) == Some(&quote) {
            // Some databases treat backslash-quote as an escaped quote and
            // others end the string here.
            return Err("backslash before a quote is read differently across databases".into());
        }
        if chars[i] == quote {
            if chars.get(i + 1) == Some(&quote) {
                if capture_ident {
                    ident.push(quote);
                }
                i += 2; // doubled quote: still inside
                continue;
            }
            return Ok((i + 1, capture_ident.then(|| ident.to_uppercase())));
        }
        if capture_ident {
            ident.push(chars[i]);
        }
        i += 1;
    }
    Err(format!("unterminated {quote} quote"))
}

/// Skip `[ ... ]`. This is a quoted name in SQLite and SQL Server (such as
/// `[Amount (USD)]`) but an array index or constructor elsewhere, so it is
/// only accepted when its contents cannot smuggle a dangerous function call
/// or nested statement (such as `ARRAY[pg_read_file(...)]`).
fn skip_bracketed(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 1;
    let mut saw_paren = false;
    while i < chars.len() {
        match chars[i] {
            ']' if chars.get(i + 1) == Some(&']') => {
                return Err("doubled ']]' inside '[...]' is read differently across databases".into());
            }
            ']' => {
                if saw_paren {
                    check_bracketed_call(&chars[start + 1..i])?;
                }
                return Ok(i + 1);
            }
            '\'' | '"' | '`' | ';' | '[' | '-' | '/' | '$' | '#' => {
                return Err("'[...]' with punctuation inside is read differently across databases".into());
            }
            '(' | ')' => {
                saw_paren = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    Err("unterminated '['".into())
}

/// Refuse dangerous function calls (`ARRAY[pg_read_file(...)]`) or nested
/// mutation/DDL/session keywords inside parenthesised `[...]` expressions,
/// while still allowing ordinary bracketed column names like `[Amount (USD)]`.
fn check_bracketed_call(inner: &[char]) -> Result<(), String> {
    let mut i = 0;
    while i < inner.len() {
        let c = inner[i];
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < inner.len() && is_word_char(inner[i]) {
                i += 1;
            }
            let word: String = inner[start..i].iter().collect();
            let upper = word.to_uppercase();
            let mut next = i;
            while next < inner.len() && inner[next].is_whitespace() {
                next += 1;
            }
            let followed_by_paren = inner.get(next) == Some(&'(');
            if (inner.get(next) == Some(&'.') && ORACLE_PACKAGES.contains(&upper.as_str()))
                || (followed_by_paren && (is_dangerous_function(&upper) || upper == "HTTPURITYPE"))
                || WRITE_WORDS.contains(&upper.as_str())
                || EMBEDDED_DDL_WORDS.contains(&upper.as_str())
                || SESSION_WORDS.contains(&upper.as_str())
            {
                return Err(format!("'[...]' containing {upper} with parentheses is not allowed"));
            }
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// Skip a `$name` or `$1` parameter. Refuses `$$` and `$tag$`, which start
/// a string in PostgreSQL and DuckDB (where tags may include any non-ASCII
/// character) but not elsewhere. Looks ahead over non-ASCII without consuming
/// it so a keyword can never hide inside a `$` token.
fn skip_dollar(chars: &[char], start: usize) -> Result<usize, String> {
    let mut probe = start + 1;
    while probe < chars.len()
        && (chars[probe].is_ascii_alphanumeric() || chars[probe] == '_' || !chars[probe].is_ascii())
    {
        probe += 1;
    }
    if chars.get(probe) == Some(&'$') {
        return Err("dollar-quoted strings are read differently across databases".into());
    }
    let mut i = start + 1;
    while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
        i += 1;
    }
    Ok(i)
}

// ---------------------------------------------------------------------------
// Classifier
// ---------------------------------------------------------------------------

/// Row-mutation words that can legitimately appear inside a single-statement
/// `WITH ...` CTE write or `SELECT ... INTO`. (SAFE-006)
const WRITE_WORDS: &[&str] = &["INSERT", "UPDATE", "DELETE", "MERGE", "INTO"];

/// DDL / permission words that cannot appear inside a read query except via a
/// semicolon-less second statement (e.g. T-SQL `SELECT 1 DROP TABLE t`).
/// Classified as `Kind::Multiple` so they are refused even on `write = on`.
const EMBEDDED_DDL_WORDS: &[&str] = &[
    "CREATE", "DROP", "UNDROP", "ALTER", "TRUNCATE", "GRANT", "REVOKE", "DENY",
];

/// Session, admin, stored-procedure, or out-of-band words that must NEVER run
/// (neither in read-only mode, `write = on`, nor `propose_statement`).
const SESSION_WORDS: &[&str] = &[
    "ATTACH",
    "DETACH",
    "PRAGMA",
    "VACUUM",
    "REINDEX",
    "CALL",
    "EXEC",
    "EXECUTE",
    "DBCC",
    "SHUTDOWN",
    "BACKUP",
    "RESTORE",
    "BULK",
    "KILL",
    "RECONFIGURE",
    "CHECKPOINT",
    "WAITFOR",
    "OPENROWSET",
    "OPENDATASOURCE",
    "OPENQUERY",
    "WRITETEXT",
    "UPDATETEXT",
    "COMMIT",
    "ROLLBACK",
    "USE",
    "SET",
];

/// Server-filesystem and extension-loading function calls (matched only when
/// immediately followed by `(` so column names are unaffected). Refused in all
/// modes as defense in depth even if privacy mode is off.
const DANGEROUS_FUNCTIONS: &[&str] = &[
    "PG_READ_FILE",
    "PG_READ_BINARY_FILE",
    "PG_LS_DIR",
    "PG_STAT_FILE",
    "PG_FILE_WRITE",
    "LO_IMPORT",
    "LO_EXPORT",
    "LOAD_EXTENSION",
    "LOAD_FILE",
    // ClickHouse external-I/O, filesystem, executable, and SSRF table functions
    // (matched only when immediately followed by `(`, so column names stay allowed).
    "FILE",
    "URL",
    "URLCLUSTER",
    "S3",
    "S3CLUSTER",
    "GCS",
    "AZUREBLOBSTORAGE",
    "AZUREBLOBSTORAGECLUSTER",
    "HDFS",
    "HDFSCLUSTER",
    "REMOTE",
    "REMOTESECURE",
    "CLUSTER",
    "CLUSTERALLREPLICAS",
    "MYSQL",
    "POSTGRESQL",
    "MONGODB",
    "REDIS",
    "ODBC",
    "JDBC",
    "SQLITE",
    "EXECUTABLE",
    "ICEBERG",
    "ICEBERGS3",
    "ICEBERGAZURE",
    "ICEBERGHDFS",
    "ICEBERGLOCAL",
    "DELTALAKE",
    "DELTALAKES3",
    "HUDI",
    "INPUT",
    // DuckDB's lakehouse extensions: functions that commit, expire, rewrite,
    // delete or register files, or copy one lake into another. (DB-048)
    "DUCKLAKE_ADD_DATA_FILES",
    "DUCKLAKE_CLEANUP_OLD_FILES",
    "DUCKLAKE_COMMIT",
    "DUCKLAKE_DELETE_ORPHANED_FILES",
    "DUCKLAKE_EXPIRE_SNAPSHOTS",
    "DUCKLAKE_FLUSH_INLINED_DATA",
    "DUCKLAKE_MERGE_ADJACENT_FILES",
    "DUCKLAKE_REWRITE_DATA_FILES",
    "DUCKLAKE_SET_COMMIT_MESSAGE",
    "DUCKLAKE_SET_OPTION",
    "ICEBERG_EXPIRE_SNAPSHOTS",
    "ICEBERG_REWRITE_DATA_FILES",
    "ICEBERG_ROLLBACK_TO_SNAPSHOT",
    "ICEBERG_TO_DUCKLAKE",
    "DELTA_SET_TRANSACTION_VERSION",
];

// Oracle package members may be invoked without parentheses.
const ORACLE_PACKAGES: &[&str] = &[
    "DBMS_SCHEDULER",
    "DBMS_SQL",
    "DBMS_PIPE",
    "DBMS_LOCK",
    "DBMS_OUTPUT",
    "DBMS_XMLQUERY",
    "UTL_FILE",
    "UTL_HTTP",
    "UTL_TCP",
    "UTL_SMTP",
    "UTL_INADDR",
    "HTTPURITYPE",
];

/// Read-only Snowflake `SYSTEM$*` inspection helpers allowed in `SELECT`.
/// Every other `SYSTEM$*()` call fails closed as `Kind::Session` because
/// Snowflake exposes query-cancellation, session-abort, notification, and
/// replication mutations as `SYSTEM$` scalar functions.
const SAFE_SNOWFLAKE_SYSTEM_FUNCTIONS: &[&str] = &[
    "SYSTEM$TYPEOF",
    "SYSTEM$CLUSTERING_INFORMATION",
    "SYSTEM$CLUSTERING_DEPTH",
    "SYSTEM$EXPLAIN_PLAN_JSON",
    "SYSTEM$GET_TAG",
    "SYSTEM$GET_TAG_ON_CURRENT_COLUMN",
    "SYSTEM$GET_TAG_ON_CURRENT_TABLE",
    "SYSTEM$WHITELIST",
    "SYSTEM$ALLOWLIST",
    "SYSTEM$STREAM_HAS_DATA",
    "SYSTEM$STREAM_GET_TABLE_TIMESTAMP",
    "SYSTEM$PIPE_STATUS",
];

fn is_dangerous_function(upper: &str) -> bool {
    DANGEROUS_FUNCTIONS.contains(&upper)
        || (upper.starts_with("SYSTEM$") && !SAFE_SNOWFLAKE_SYSTEM_FUNCTIONS.contains(&upper))
}

fn classify_statement(tokens: &[Token]) -> Verdict {
    // `((SELECT 1))` is legal in some databases; look past leading parens.
    let start = tokens
        .iter()
        .position(|t| *t != Token::OpenParen)
        .unwrap_or(tokens.len());
    let tokens = &tokens[start..];

    let Some(Token::Word(first)) = tokens.first() else {
        return Verdict::new(Kind::Unknown, "does not start with a keyword");
    };

    // A package call in a confirmed INSERT or DDL has the same effects as in SELECT.
    for pair in tokens.windows(2) {
        let forbidden = match (&pair[0], &pair[1]) {
            (Token::Word(name) | Token::QuotedIdent(name), Token::Dot) => ORACLE_PACKAGES.contains(&name.as_str()),
            (Token::Word(name) | Token::QuotedIdent(name), Token::OpenParen) => name == "HTTPURITYPE",
            (Token::Word(a), Token::Word(b)) => a == "BEGIN" || a == "DECLARE" || (a == "EXECUTE" && b == "IMMEDIATE"),
            _ => false,
        };
        if forbidden {
            return Verdict::new(
                Kind::Session,
                "Oracle procedural SQL and privileged package calls are refused",
            );
        }
    }

    match first.as_str() {
        "SELECT" | "VALUES" => scan_read(tokens),
        "WITH" => {
            let verdict = scan_read(tokens);
            if verdict.kind != Kind::Read {
                return verdict;
            }
            with_main_statement(tokens).unwrap_or(verdict)
        }

        // `SHOW CREATE TABLE` and `SHOW GRANT` legitimately include one
        // DDL/permission keyword right after `SHOW`; scan everything after it.
        "SHOW" => {
            let start = match tokens.get(1) {
                Some(Token::Word(w)) if matches!(w.as_str(), "CREATE" | "GRANT") => 2,
                _ => 1,
            };
            scan_read(&tokens[start..])
        }
        "DESCRIBE" | "DESC" => scan_read(&tokens[1..]),

        "EXPLAIN" => {
            // Some databases execute the statement under EXPLAIN ANALYZE, so
            // an EXPLAIN is only as safe as the statement it explains.
            // TDengine spells its verbosity `VERBOSE true` (DB-052).
            let options = [
                "TRUE",
                "FALSE",
                "QUERY",
                "PLAN",
                "ANALYZE",
                "VERBOSE",
                "EXTENDED",
                "FORMATTED",
                "USING",
                "TEXT",
                "JSON",
                "TABULAR",
                "AST",
                "SYNTAX",
                "PIPELINE",
                "ESTIMATE",
            ];
            let rest = tokens[1..]
                .iter()
                .position(|t| !matches!(t, Token::Word(w) if options.contains(&w.as_str())))
                .map_or(&[][..], |n| &tokens[1 + n..]);
            classify_statement(rest)
        }

        "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "MERGE" | "UPSERT" | "COPY" | "LOAD" => {
            let mut verdict = Verdict::new(Kind::Write, format!("{first} changes data"));
            if matches!(first.as_str(), "UPDATE" | "DELETE") {
                verdict.missing_where = !has_where_at_same_depth(&tokens[1..]);
            }
            verdict
        }

        "CREATE" | "DROP" | "UNDROP" | "ALTER" | "TRUNCATE" | "RENAME" | "EXCHANGE" | "COMMENT" | "GRANT"
        | "REVOKE" | "DENY" => Verdict::new(Kind::Ddl, format!("{first} changes structure or permissions")),

        "BEGIN" | "START" | "COMMIT" | "END" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "SET" | "RESET" | "USE"
        | "PRAGMA" | "ATTACH" | "DETACH" | "VACUUM" | "ANALYZE" | "REINDEX" | "LOCK" | "UNLOCK" | "FLUSH"
        | "PREPARE" | "DEALLOCATE" | "HANDLER" | "SYSTEM" | "KILL" | "OPTIMIZE" | "BACKUP" | "RESTORE" => {
            Verdict::new(Kind::Session, format!("{first} changes session or database state"))
        }

        _ => Verdict::new(Kind::Unknown, format!("{first} is not a recognised read statement")),
    }
}

/// Why a `WITH` statement is not a read, judged by what follows its
/// common table expressions: Teradata's `INS`, `UPD` and `DEL` and SAP
/// HANA's `UPSERT` may follow them as the statement itself, and are not
/// words a read can be told apart from by name alone. So whatever follows a
/// bracketed part at the top level must be `AS`, a comma, the clauses a
/// common table expression may carry, or the start of a read: `SELECT`,
/// `VALUES`, `TABLE`, Hive's `FROM` or a bracket. (SAFE-010)
fn with_main_statement(tokens: &[Token]) -> Option<Verdict> {
    let mut depth = 0usize;
    let mut after_close = false;
    for token in &tokens[1..] {
        match token {
            Token::OpenParen => {
                if depth == 0 && after_close {
                    // `WITH x AS (...) (SELECT ...)`: the read, in brackets.
                    return None;
                }
                depth += 1;
            }
            Token::CloseParen => {
                depth = depth.saturating_sub(1);
                after_close = depth == 0;
                continue;
            }
            Token::Word(word) if depth == 0 => {
                if matches!(word.as_str(), "SELECT" | "VALUES" | "TABLE" | "FROM") {
                    return None;
                }
                let follows_a_definition = matches!(
                    word.as_str(),
                    "AS" | "SEARCH" | "CYCLE" | "MATERIALIZED" | "NOT" | "RECURSIVE"
                );
                if after_close && !follows_a_definition {
                    return Some(Verdict::new(
                        Kind::Unknown,
                        format!("{word} after common table expressions is not a recognised read"),
                    ));
                }
            }
            _ => {}
        }
        after_close = false;
    }
    None
}

/// A statement that starts like a read is a read only if no change word,
/// session/admin word, or server-filesystem function call appears in it.
fn scan_read(tokens: &[Token]) -> Verdict {
    for (i, token) in tokens.iter().enumerate() {
        let next_is_paren = tokens.get(i + 1) == Some(&Token::OpenParen);
        if let Token::QuotedIdent(ident) = token {
            if next_is_paren && is_dangerous_function(ident) {
                return Verdict::new(
                    Kind::Session,
                    format!("{ident}() accesses server files, extensions, or system admin functions"),
                );
            }
            // Quoting changes nothing: "nextval"('s') calls the same function
            // and "S"."NEXTVAL" reads the same pseudo-column as the bare words.
            let after_dot = i > 0 && tokens[i - 1] == Token::Dot;
            let advances = match ident.as_str() {
                "NEXTVAL" => next_is_paren || after_dot,
                "SETVAL" | "GEN_ID" => next_is_paren,
                _ => false,
            };
            if advances {
                return Verdict::new(Kind::Write, "advancing a sequence changes data");
            }
            if matches!(ident.as_str(), "RDB$SET_CONTEXT" | "RDB$RESET_CONTEXT") && next_is_paren {
                return Verdict::new(Kind::Session, format!("{ident}() changes session state"));
            }
            continue;
        }
        let Token::Word(word) = token else { continue };

        if next_is_paren && is_dangerous_function(word) {
            return Verdict::new(
                Kind::Session,
                format!("{word}() accesses server files, extensions, or system admin functions"),
            );
        }
        // Advancing a sequence is a write: nextval() and setval() (PostgreSQL,
        // DuckDB, MariaDB), NEXT VALUE FOR (standard SQL, SQL Server, Db2,
        // Couchbase, Firebird), NEXTVAL FOR (Db2, Couchbase), s.NEXTVAL
        // (Oracle, Snowflake, SAP HANA) and GEN_ID() (Firebird, where a
        // read-only transaction does not stop it).
        let next_word = |k: usize| match tokens.get(i + k) {
            Some(Token::Word(w)) => w.as_str(),
            _ => "",
        };
        let after_dot = i > 0 && tokens[i - 1] == Token::Dot;
        let advances = match word.as_str() {
            "NEXTVAL" => next_is_paren || after_dot || next_word(1) == "FOR",
            "SETVAL" | "GEN_ID" => next_is_paren,
            "NEXT" => next_word(1) == "VALUE" && next_word(2) == "FOR",
            _ => false,
        };
        if advances {
            return Verdict::new(Kind::Write, "advancing a sequence changes data");
        }
        // Firebird's WITH LOCK locks each row it returns by writing a new
        // version of it; a common table expression named LOCK is followed
        // by AS or a column list instead. (DB-054)
        if word == "WITH"
            && next_word(1) == "LOCK"
            && next_word(2) != "AS"
            && tokens.get(i + 2) != Some(&Token::OpenParen)
        {
            return Verdict::new(Kind::Write, "WITH LOCK locks rows by writing to them");
        }
        // Firebird: setting a context variable works inside a read-only
        // transaction (checked live), and Firebird 5.0.4's RDB$RESET_CONTEXT
        // clears a whole context namespace the same way; the profiler writes
        // its own tables in a transaction of its own; and an autonomous
        // transaction is PSQL that commits on its own, never part of a read.
        // (DB-054)
        let firebird_action = (matches!(word.as_str(), "RDB$SET_CONTEXT" | "RDB$RESET_CONTEXT") && next_is_paren)
            || word == "RDB$PROFILER"
            || (word == "AUTONOMOUS" && next_word(1) == "TRANSACTION");
        if firebird_action {
            return Verdict::new(
                Kind::Session,
                format!("contains {word}, which acts outside a read-only transaction"),
            );
        }
        // Inside a read, USE KEYS (Couchbase) and USE INDEX (Couchbase,
        // MySQL) are hints, not a change of database, when a value or an
        // index list follows. Without one, SQL Server reads `USE KEYS` as a
        // second statement that switches to a database named KEYS.
        let hint = word == "USE"
            && match next_word(1) {
                "KEYS" => matches!(tokens.get(i + 2), Some(Token::Other | Token::QuotedIdent(_))),
                "INDEX" => tokens.get(i + 2) == Some(&Token::OpenParen),
                _ => false,
            };
        if SESSION_WORDS.contains(&word.as_str()) && !hint {
            return Verdict::new(
                Kind::Session,
                format!("contains {word}, which changes session or runs commands"),
            );
        }
        if EMBEDDED_DDL_WORDS.contains(&word.as_str()) {
            return Verdict::new(
                Kind::Multiple,
                format!("contains {word} inside a read statement (only one statement may be run at a time)"),
            );
        }

        if word == "INTO"
            && matches!(
                tokens.get(i + 1),
                Some(Token::Word(next)) if matches!(next.as_str(), "OUTFILE" | "DUMPFILE")
            )
        {
            return Verdict::new(Kind::Session, "INTO OUTFILE/DUMPFILE writes to the server filesystem");
        }

        // `replace(x, 'a', 'b')` is a common string function; `REPLACE INTO`
        // is a write. The opening paren tells them apart.
        let is_replace_statement = word == "REPLACE" && !next_is_paren;

        if is_replace_statement || WRITE_WORDS.contains(&word.as_str()) {
            let mut verdict = Verdict::new(Kind::Write, format!("contains {word}, which can change data"));
            // Catch `WITH c AS (SELECT ... WHERE ...) DELETE FROM t` and
            // `WITH gone AS (DELETE FROM t RETURNING *) SELECT * FROM gone`
            // missing a `WHERE` clause at the same nesting level. (SAFE-006)
            if matches!(word.as_str(), "UPDATE" | "DELETE") {
                verdict.missing_where = !has_where_at_same_depth(&tokens[i + 1..]);
            }
            return verdict;
        }
    }
    Verdict::new(Kind::Read, "read")
}

/// True when `tokens` contains a `WHERE` keyword at the same parenthesis depth
/// (ignoring `WHERE` inside nested subqueries or after leaving an enclosing CTE).
fn has_where_at_same_depth(tokens: &[Token]) -> bool {
    let mut rel_depth: usize = 0;
    for token in tokens {
        match token {
            Token::OpenParen => rel_depth += 1,
            Token::CloseParen if rel_depth == 0 => return false,
            Token::CloseParen => rel_depth -= 1,
            Token::Word(w) if rel_depth == 0 && w == "WHERE" => return true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_keyword_is_found_past_comments_and_parentheses() {
        assert_eq!(first_keyword("show databases").as_deref(), Some("SHOW"));
        assert_eq!(first_keyword("-- note\n((SELECT 1))").as_deref(), Some("SELECT"));
        assert_eq!(first_keyword("/* x */ DESCRIBE t").as_deref(), Some("DESCRIBE"));
        assert_eq!(first_keyword("'text'"), None);
        assert_eq!(first_keyword("SELECT 'unterminated"), None);
        assert_eq!(first_keyword(""), None);
    }
}
