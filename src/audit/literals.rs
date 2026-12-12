//! What the audit log keeps of a statement: its shape with every literal
//! replaced by `?`, or, where gridpnt cannot be sure where a literal
//! starts and ends, only its kind (AGENT-006, IFACE-020, AGENT-005).
//!
//! A masker that guesses at a language leaks whatever it guesses wrong: a
//! double-quoted string MySQL reads as a value, a backslash that ends a
//! string in one database and escapes in another, a bare search term. So
//! this fails closed. A statement keeps its shape only in a dialect whose
//! literals a real tokenizer in gridpnt reads, and that
//! `tests/audit_literals.rs` covers form by form:
//!
//! - the SQL dialects in [`MASKED_SQL`], read by the language server's own
//!   lexer for that dialect, and only when the guard's stricter lexer
//!   accepts the text too (it refuses every form dialects read
//!   differently: `\'`, `$$`, nested comments, `#`, `//`);
//! - one JSON value, read by the guard's strict JSON reader: values go,
//!   and so does every key but one the language defines (its operators,
//!   options and commands) and a field a schema-bearing catalog already
//!   knows for the collection read, since a key can be a value too (a map
//!   keyed by e-mail address, a document store's sampled field);
//! - a Redis command, read by the guard's own reader: the command word
//!   stays, each argument is `?`;
//! - an A1 cell range, which holds no value, when the guard reads it as one.
//!
//! Some statements keep less even where their literals can be read,
//! because a bare word or a quoted name in them may be the value. `SET`,
//! `PRAGMA`, `ATTACH`, `CONNECT`, and the `CREATE` or `ALTER` of what holds
//! a credential (a user, role, login, secret, credential, stage,
//! integration, external data source, server, user mapping) keep their
//! kind and the name of what they set or make, never anything after it:
//! which setting names a key is not something a list of words can know,
//! so none is kept. Any other statement that carries a credential (a
//! password, a secret, a key, a token) and data loaded inline rather than
//! as a `VALUES` list keep only their kind. None of these keeps its
//! length: how long a statement holding a key is gives away a little of
//! the key.
//!
//! Everything else keeps only its kind: the first keyword or command word
//! and its length, such as `SELECT (63 characters)`; the length too is
//! left out where the text may hold a credential or inline data.

use crate::guard::{self, QueryLanguage as L};
use std::collections::BTreeSet;
use std::sync::OnceLock;

use crate::lsp::dialect::Dialect;
use crate::lsp::json::lang::{self as json_lang, Language};
use crate::lsp::json::schema::{Object, Shape};
use crate::lsp::sql::dialects;
use crate::lsp::sql::lexer;
use crate::lsp::sql::syntax as sql;
use crate::lsp::syntax::SyntaxKind;

/// The SQL dialects whose statements keep their shape. Each has a lexer
/// profile of its own and a corpus of its literal forms. Another dialect
/// is added only with its corpus.
pub const MASKED_SQL: &[&str] = &[
    "postgres",
    "mysql",
    "sqlite",
    "duckdb",
    "tsql",
    "oracle",
    "snowflake",
    "googlesql",
    "spark",
    "trino",
    "redshift",
    "clickhouse",
];

/// Dialects where a double-quoted token can be a string: MySQL, BigQuery
/// and Spark always, SQLite when no column has the name, ClickHouse and
/// SQL Server by a setting. Their lexers may read it as a name; the log
/// takes it for a value.
const DOUBLE_QUOTE_STRINGS: &[&str] = &["sqlite", "mysql", "googlesql", "clickhouse", "spark", "tsql"];

/// `text` as the audit log keeps it for a connection in `dialect`.
/// `fields` names the fields the catalog already knows for a collection,
/// or for every cached one when given `None`.
pub fn shape(dialect: &Dialect, text: &str, fields: &dyn Fn(Option<&str>) -> Vec<String>) -> String {
    let masked = match dialect.language {
        L::Sql if MASKED_SQL.contains(&dialect.id) => sql_shape(dialect.id, text).map(|shape| match shape {
            SqlShape::Masked(masked) => masked,
            SqlShape::Named(named) => named,
            SqlShape::Kind => first_word(dialect.language, text).unwrap_or_default(),
        }),
        L::Firestore | L::Mango | L::Vector | L::Etcd | L::AzureTable | L::Meilisearch | L::Rtdb | L::Mql => {
            json_shape(dialect.language, text, fields)
        }
        L::Solr if text.trim_start().starts_with('{') => json_shape(dialect.language, text, fields),
        L::Redis => redis_shape(text),
        L::A1 => guard::a1::parse(text).ok().map(|_| text.to_string()),
        _ => None,
    };
    masked.unwrap_or_else(|| kind_only(dialect.language, text))
}

/// The statement's first keyword or command word, if it names no value,
/// and its length in characters. The length is left out where the text
/// may hold a password or a key (see [`may_hold_secret`]): how long it is
/// gives away a little of it.
fn kind_only(language: L, text: &str) -> String {
    let word = first_word(language, text);
    if may_hold_secret(language, text) {
        return word.unwrap_or_default();
    }
    let count = text.chars().count();
    let length = format!("({count} character{})", if count == 1 { "" } else { "s" });
    match word {
        Some(word) => format!("{word} {length}"),
        None => length,
    }
}

/// Words that start a statement which, read or not, may set or carry a
/// credential or load data inline: a setting, an attach, a connection, a
/// `CREATE` or `ALTER` (of a user, a secret ...), a `GRANT ... IDENTIFIED
/// BY`, a `COPY` with keys, a replication source, an `INSERT`; and other
/// languages' ways to make a user with a password, SurrealQL's `DEFINE
/// USER` and Neo4j's `CALL dbms.security.createUser`.
const SECRET_STARTS: &[&str] = &[
    "SET", "PRAGMA", "ATTACH", "CONNECT", "CREATE", "ALTER", "GRANT", "COPY", "CHANGE", "INSERT", "REPLACE", "UPSERT",
    "DEFINE", "CALL",
];

/// Whether text that is logged by its kind alone may hold a password, a
/// key or inline data, judged by the first word of each part between
/// `;`s. Text gridpnt could not read is split crudely: a `;` inside a
/// string only makes more parts to judge.
fn may_hold_secret(language: L, text: &str) -> bool {
    text.split(';').any(|part| match first_word(language, part) {
        Some(word) if language == L::Redis => REDIS_CREDENTIAL_COMMANDS.iter().any(|c| c.eq_ignore_ascii_case(&word)),
        Some(word) => SECRET_STARTS.iter().any(|w| w.eq_ignore_ascii_case(&word)),
        None => false,
    })
}

/// The word that says what a statement does. In SPL a search starts with
/// an implied `search` whose terms are values, and a LogsQL query is only
/// filters, so neither gives a word from the text; nor does a JSON query.
fn first_word(language: L, text: &str) -> Option<String> {
    let rest = text.trim_start();
    let rest = match language {
        L::Spl => match rest.strip_prefix('|') {
            Some(after) => after,
            None => return Some("search".into()),
        },
        L::LogsQl
        | L::Firestore
        | L::Mango
        | L::Vector
        | L::Etcd
        | L::AzureTable
        | L::Meilisearch
        | L::Rtdb
        | L::Mql => return None,
        // A word Redis does not know may be a key or a value.
        // A credential command is named by gridpnt's own list.
        L::Redis => {
            let word = rest.split_whitespace().next()?;
            let credential = REDIS_CREDENTIAL_COMMANDS.iter().find(|c| c.eq_ignore_ascii_case(word));
            return credential
                .map(|c| c.to_string())
                .or_else(|| redis_command(word).map(str::to_string));
        }
        _ => skip_comments(rest),
    };
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let word = &rest[..end];
    let plain = !word.is_empty() && word.len() <= 32 && word.starts_with(|c: char| c.is_ascii_alphabetic());
    // A word glued to a quote or a digit, such as `E'x'`, is not a keyword.
    let glued = rest[end..].starts_with(['\'', '"', '`']);
    (plain && !glued).then(|| word.to_string())
}

/// `text` past any leading `--`, `//`, `#` and `/* */` comments and open
/// parentheses.
fn skip_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        if text.starts_with("--") || text.starts_with("//") || text.starts_with('#') {
            text = text.find('\n').map_or("", |at| &text[at..]);
        } else if let Some(body) = text.strip_prefix("/*") {
            text = body.find("*/").map_or("", |at| &body[at + 2..]);
        } else {
            return text;
        }
    }
}

/// What one SQL token becomes in the log.
enum Part<'a> {
    /// Whitespace or a comment: its text, or a space for a comment.
    Gap(&'a str),
    /// A name, a keyword, punctuation or a placeholder, as written.
    Kept(&'a str),
    /// A word that could be part of a value written without quotes, such
    /// as a bare UUID: kept only when it stands alone.
    Word(&'a str),
    /// `-`, which joins the parts of a bare UUID.
    Dash,
    /// A string or a number.
    Value,
}

/// What a SQL text keeps in the log.
enum SqlShape {
    /// Its statements with every literal `?`.
    Masked(String),
    /// One statement's kind and target name alone, as `SET a.b`.
    Named(String),
    /// Only the text's kind, with no length: a statement in it carries a
    /// credential or loads data inline.
    Kind,
}

/// A SQL statement with every string and number replaced by `?` and its
/// comments left out, or only its kind and target name (see
/// [`named_only`]), or `None` when either lexer finds anything it cannot
/// be sure of.
fn sql_shape(id: &str, text: &str) -> Option<SqlShape> {
    if guard::pieces(text).refused.is_some() {
        return None;
    }
    let profile = dialects::profile(id);
    let double_quote_strings = DOUBLE_QUOTE_STRINGS.contains(&id);
    let mut parts = Vec::new();
    // The tokens of each statement, to tell what it does.
    let mut statements: Vec<Vec<Token<'_>>> = vec![Vec::new()];
    let mut at = 0;
    for lexeme in lexer::lex_with(text, &profile.lexing, profile.grammar) {
        let piece = text.get(at..at + lexeme.len)?;
        at += lexeme.len;
        let part = match sql_part(lexeme.kind, piece)? {
            Part::Kept(name) if double_quote_strings && name.starts_with('"') => Part::Value,
            part => part,
        };
        if lexeme.kind == SyntaxKind::SEPARATOR && piece == ";" {
            statements.push(Vec::new());
        } else {
            statements.last_mut()?.push((lexeme.kind, piece));
        }
        parts.push(part);
    }
    statements.retain(|tokens| tokens.iter().any(|&(kind, _)| !is_gap(kind)));
    let named: Vec<Option<String>> = statements
        .iter()
        .map(|tokens| named_only(tokens, double_quote_strings))
        .collect();
    match named.as_slice() {
        [Some(named)] => return Some(SqlShape::Named(named.clone())),
        // Among other statements, the text keeps only its kind.
        named if named.iter().any(Option::is_some) => return Some(SqlShape::Kind),
        _ => {}
    }
    if statements.iter().any(|tokens| {
        let words = upper_words(tokens);
        carries_credential(&words) || loads_inline(&words)
    }) {
        return Some(SqlShape::Kind);
    }
    Some(SqlShape::Masked(render(&parts)))
}

/// One SQL token: its kind and its text.
type Token<'a> = (SyntaxKind, &'a str);

fn is_gap(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::WHITESPACE | SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT
    )
}

fn is_word(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        sql::IDENT | sql::KEYWORD | sql::SOFT_KEYWORD | sql::FUNCTION_NAME | sql::TYPE_WORD
    )
}

/// A statement's words, upper-cased.
fn upper_words(tokens: &[Token<'_>]) -> Vec<String> {
    tokens
        .iter()
        .filter(|&&(kind, _)| is_word(kind))
        .map(|(_, piece)| piece.to_ascii_uppercase())
        .collect()
}

/// What a `CREATE` or `ALTER` makes or changes that holds a credential,
/// longest first, and whether its own name may be kept. A user's, role's
/// or login's name is half of a login, as is the user a mapping is for,
/// so those keep none.
const CREDENTIAL_HOLDERS: &[(&[&str], bool)] = &[
    (&["DATABASE", "SCOPED", "CREDENTIAL"], true),
    (&["EXTERNAL", "DATA", "SOURCE"], true),
    (&["EXTERNAL", "ACCESS", "INTEGRATION"], true),
    (&["COLUMN", "ENCRYPTION", "KEY"], true),
    (&["COLUMN", "MASTER", "KEY"], true),
    (&["STORAGE", "INTEGRATION"], true),
    (&["STORAGE", "CREDENTIAL"], true),
    (&["API", "INTEGRATION"], true),
    (&["NOTIFICATION", "INTEGRATION"], true),
    (&["SECURITY", "INTEGRATION"], true),
    (&["CATALOG", "INTEGRATION"], true),
    (&["FOREIGN", "SERVER"], true),
    (&["DATABASE", "LINK"], true),
    (&["MASTER", "KEY"], true),
    (&["SYMMETRIC", "KEY"], true),
    (&["ASYMMETRIC", "KEY"], true),
    (&["USER", "MAPPING"], false),
    (&["APPLICATION", "ROLE"], false),
    (&["USER"], false),
    (&["ROLE"], false),
    (&["LOGIN"], false),
    (&["GROUP"], false),
    (&["SECRET"], true),
    (&["CREDENTIAL"], true),
    (&["STAGE"], true),
    (&["INTEGRATION"], true),
    (&["SERVER"], true),
    (&["CONNECTION"], true),
    (&["KEY"], true),
];

/// Words that may stand between `CREATE` or `ALTER` and what it makes.
const CREATE_MODIFIERS: &[&str] = &["OR", "REPLACE", "PERSISTENT", "TEMPORARY", "TEMP", "PUBLIC"];

/// Words that may stand between `SET` and the setting's name.
const SET_SCOPES: &[&str] = &[
    "SESSION",
    "LOCAL",
    "GLOBAL",
    "PERSIST",
    "PERSIST_ONLY",
    "VAR",
    "VARIABLE",
];

/// For a statement that sets a setting (`SET`, `PRAGMA`, `ALTER SESSION`
/// or `SYSTEM`), attaches a database, connects, or makes or changes what
/// holds a credential: its kind and the name of what it sets, attaches or
/// makes, such as `SET fs.s3a.access.key`, `ATTACH a`, `CREATE STAGE s` or
/// `CONNECT`. Nothing after the name is kept, in any form: a bare word
/// there may be a key. `None` for any other statement.
fn named_only(tokens: &[Token<'_>], double_quote_strings: bool) -> Option<String> {
    // Where each token that is not whitespace or a comment stands.
    let solid: Vec<usize> = (0..tokens.len()).filter(|&i| !is_gap(tokens[i].0)).collect();
    let word = |n: usize| {
        solid
            .get(n)
            .map(|&i| tokens[i])
            .filter(|&(kind, _)| is_word(kind))
            .map(|(_, piece)| piece.to_ascii_uppercase())
            .unwrap_or_default()
    };
    let name_at = |n: usize| {
        solid
            .get(n)
            .and_then(|&i| name_from(&tokens[i..], double_quote_strings))
    };
    let with_name = |kind: String, name: Option<String>| match name {
        Some(name) => format!("{kind} {name}"),
        None => kind,
    };
    let first = word(0);
    match first.as_str() {
        "SET" => {
            let n = (1..).find(|&n| !SET_SCOPES.contains(&word(n).as_str()))?;
            Some(with_name(first, name_at(n)))
        }
        "PRAGMA" => Some(with_name(first, name_at(1))),
        "ATTACH" => {
            let name = (1..solid.len()).find(|&n| word(n) == "AS").and_then(|n| name_at(n + 1));
            Some(with_name(first, name))
        }
        "CONNECT" => Some(first),
        "CREATE" | "ALTER" => {
            let mut n = (1..).find(|&n| !CREATE_MODIFIERS.contains(&word(n).as_str()))?;
            if first == "ALTER" && matches!(word(n).as_str(), "SESSION" | "SYSTEM") {
                let kind = format!("ALTER {}", word(n));
                n += 1;
                if word(n) == "SET" {
                    n += 1;
                }
                return Some(with_name(kind, name_at(n)));
            }
            let &(object, named) = CREDENTIAL_HOLDERS
                .iter()
                .find(|(object, _)| object.iter().enumerate().all(|(k, w)| word(n + k) == *w))?;
            n += object.len();
            if word(n) == "IF" {
                n += if word(n + 1) == "NOT" { 3 } else { 2 };
            }
            let kind = format!("{first} {}", object.join(" "));
            Some(with_name(kind, if named { name_at(n) } else { None }))
        }
        _ => None,
    }
}

/// The dotted name `tokens` start with, such as `fs.s3a.access.key`,
/// `main.key`, `"My Stage"` or `@name`, written with nothing between its
/// parts; `None` when they start with anything else. A double-quoted
/// token is not a name where it can be a string.
fn name_from(tokens: &[Token<'_>], double_quote_strings: bool) -> Option<String> {
    fn part<'a>(&(kind, piece): &Token<'a>, double_quote_strings: bool) -> Option<&'a str> {
        match kind {
            kind if is_word(kind) => {
                let named = piece.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && piece.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
                named.then_some(piece)
            }
            SyntaxKind::QUOTED_NAME if !(double_quote_strings && piece.starts_with('"')) => Some(piece),
            sql::PARAMETER => {
                let name = piece.trim_start_matches('@');
                let plain = piece.starts_with('@')
                    && !name.is_empty()
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
                plain.then_some(piece)
            }
            _ => None,
        }
    }
    let mut name = part(tokens.first()?, double_quote_strings)?.to_string();
    let mut rest = &tokens[1..];
    while let [(sql::DOT, _), next, ..] = rest {
        let Some(more) = part(next, double_quote_strings) else {
            break;
        };
        name.push('.');
        name.push_str(more);
        rest = &rest[2..];
    }
    Some(name)
}

/// Parts of a word that name a credential, as in `PASSWORD`,
/// `IDENTIFIED BY`, `CREDENTIALS = (...)`, `SECRET_ACCESS_KEY` or
/// `SESSION_TOKEN`.
const CREDENTIAL_PARTS: &[&str] = &[
    "PASSWORD",
    "PASSWD",
    "IDENTIFIED",
    "CREDENTIAL",
    "CREDENTIALS",
    "SECRET",
    "SECRETS",
    "TOKEN",
];

/// What a `CREATE` or `ALTER` makes or changes that holds a credential:
/// `CREATE USER`, `ALTER ROLE`, `CREATE LOGIN`, `CREATE USER MAPPING`,
/// `CREATE COLUMN MASTER KEY`, DuckDB's `CREATE SECRET`.
const CREDENTIAL_OBJECTS: &[&str] = &[
    "USER",
    "ROLE",
    "LOGIN",
    "GROUP",
    "KEY",
    "SECRET",
    "CREDENTIAL",
    "MAPPING",
];

/// Whether a statement's words say it sets or carries a credential: a
/// word with a credential part (a `_KEY` part counts too, as in
/// `AWS_KEY_ID`), or a `CREATE` or `ALTER` of a user, role, login, key or
/// secret. A column called `password` or `api_key` makes a statement keep
/// only its kind too: that loses its shape, never a value.
fn carries_credential(words: &[String]) -> bool {
    let credential_word = |word: &String| {
        let parts: Vec<&str> = word.split('_').collect();
        parts.iter().any(|part| CREDENTIAL_PARTS.contains(part)) || (parts.len() > 1 && parts.contains(&"KEY"))
    };
    if words.iter().any(credential_word) {
        return true;
    }
    // The object follows `CREATE` or `ALTER`, after words such as
    // `OR REPLACE`, `PERSISTENT` or `DATABASE SCOPED`.
    matches!(words.first().map(String::as_str), Some("CREATE" | "ALTER"))
        && words[1..]
            .iter()
            .take(4)
            .any(|word| CREDENTIAL_OBJECTS.contains(&word.as_str()))
}

/// Whether a statement loads data written inline, where a row's values may
/// be bare words: ClickHouse's `INSERT ... FORMAT CSV` with its rows after
/// it, an `INSERT` with no `VALUES`, query or `SET` to hold its values, and
/// `COPY ... FROM STDIN` with the rows after it.
fn loads_inline(words: &[String]) -> bool {
    let has = |word: &str| words.iter().any(|w| w == word);
    match words.first().map(String::as_str) {
        Some("INSERT" | "REPLACE" | "UPSERT") => {
            has("FORMAT") || !(has("VALUES") || has("VALUE") || has("SELECT") || has("SET"))
        }
        Some("COPY") => has("STDIN"),
        _ => false,
    }
}

fn sql_part(kind: SyntaxKind, piece: &str) -> Option<Part<'_>> {
    Some(match kind {
        SyntaxKind::WHITESPACE => Part::Gap(piece),
        SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT => Part::Gap(" "),
        SyntaxKind::STRING | SyntaxKind::NUMBER => Part::Value,
        SyntaxKind::QUOTED_NAME => Part::Kept(piece),
        sql::IDENT | sql::KEYWORD | sql::SOFT_KEYWORD | sql::FUNCTION_NAME | sql::TYPE_WORD => {
            let named = piece.starts_with(|c: char| c.is_alphabetic() || c == '_')
                && piece.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
            if named { Part::Word(piece) } else { Part::Value }
        }
        sql::PARAMETER => {
            // `?`, `$1`, `:name`, `@name`, `@@session.name`: a placeholder
            // names where a value goes. Anything else, such as `${...}`,
            // may hold one.
            let name = piece.trim_start_matches(['?', ':', '@', '$']);
            let plain =
                name.len() + 2 >= piece.len() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
            if plain { Part::Kept(piece) } else { Part::Value }
        }
        sql::OPERATOR if piece == "-" => Part::Dash,
        sql::OPERATOR
        | SyntaxKind::PUNCT
        | SyntaxKind::SEPARATOR
        | sql::COMMA
        | sql::DOT
        | sql::L_PAREN
        | sql::R_PAREN
        | sql::L_BRACK
        | sql::R_BRACK
        | sql::L_BRACE
        | sql::R_BRACE => {
            let punctuation = piece
                .chars()
                .all(|c| c.is_ascii_punctuation() && !matches!(c, '\'' | '"' | '`' | '\\'));
            if punctuation { Part::Kept(piece) } else { Part::Value }
        }
        // An unterminated string or comment, or a token kind this has not
        // been taught: the statement keeps only its kind.
        _ => return None,
    })
}

/// The parts joined. A run of words, values and dashes with nothing
/// between them that holds a value or a dash, such as the bare UUID
/// `5f3a9c1e-77b2-4d0e`, becomes one `?`: a word in it may be part of a
/// value.
fn render(parts: &[Part<'_>]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < parts.len() {
        let joinable = |part: &Part<'_>| matches!(part, Part::Word(_) | Part::Dash | Part::Value);
        if joinable(&parts[i]) {
            let end = (i..parts.len()).find(|&j| !joinable(&parts[j])).unwrap_or(parts.len());
            let run = &parts[i..end];
            if let [Part::Word(word)] = run {
                out.push_str(word);
            } else if run.iter().all(|p| matches!(p, Part::Dash)) {
                out.push_str(&"-".repeat(run.len()));
            } else {
                // A leading `-` is an operator before a value: keep it.
                let signs = run.iter().take_while(|p| matches!(p, Part::Dash)).count();
                out.push_str(&"-".repeat(signs.min(run.len() - 1)));
                out.push('?');
            }
            i = end;
            continue;
        }
        match parts[i] {
            Part::Gap(text) | Part::Kept(text) => out.push_str(text),
            Part::Word(_) | Part::Dash | Part::Value => unreachable!("joined above"),
        }
        i += 1;
    }
    out
}

/// One JSON value with every value `?` (a string `"?"`), and every key
/// `"?"` but those [`kept_key`] allows; an array of values alone is `[?]`.
fn json_shape(language: L, text: &str, fields: &dyn Fn(Option<&str>) -> Vec<String>) -> Option<String> {
    let value = guard::json::parse(text).ok()?;
    let schema = json_lang::of(language)?;
    let known: BTreeSet<String> = fields(collection_read(schema, &value).as_deref()).into_iter().collect();
    let keys = Keys {
        words: vocabulary(language),
        known: &known,
    };
    let mut out = String::new();
    json_into(&value, &keys, &mut out);
    Some(out)
}

/// The keys a JSON statement may keep.
struct Keys<'a> {
    /// Every key the language itself defines.
    words: &'a BTreeSet<&'static str>,
    /// The fields the catalog knows for the collection read.
    known: &'a BTreeSet<String>,
}

impl Keys<'_> {
    /// Whether `key` is one the language defines (an operator such as
    /// `$match` or `$eq`, an option, a command) or a field the catalog
    /// knows, alone or as a dotted path of known fields. Any other key may
    /// be a value, `$` and a name too: an operator the language does not
    /// define is masked rather than guessed at.
    fn kept(&self, key: &str) -> bool {
        self.words.contains(key)
            || self.known.contains(key)
            || (key.contains('.') && key.split('.').all(|part| self.known.contains(part)))
    }
}

/// The collection (table, index ...) a JSON statement reads, by the
/// language's own key for it, or a MongoDB command document's first key.
fn collection_read(schema: &Language, value: &guard::json::Json) -> Option<String> {
    use guard::json::Json;
    let Json::Object(pairs) = value else {
        return None;
    };
    let named = |key: &str| {
        pairs.iter().find_map(|(name, value)| match value {
            Json::String(text) if name == key => Some(text.clone()),
            _ => None,
        })
    };
    match schema.container_key {
        // A Realtime Database path's first key is what the catalog lists.
        Some(key) if schema.container == "node" => {
            named(key).map(|path| path.split('/').next().unwrap_or("").to_string())
        }
        Some(key) => named(key),
        None => match pairs.first() {
            Some((_, Json::String(collection))) if schema.root.commands().is_some() => Some(collection.clone()),
            _ => None,
        },
    }
}

/// Every key a JSON language defines anywhere in its schema: its options,
/// operators and command names.
fn vocabulary(language: L) -> &'static BTreeSet<&'static str> {
    static ALL: OnceLock<Vec<(L, BTreeSet<&'static str>)>> = OnceLock::new();
    static NONE: BTreeSet<&'static str> = BTreeSet::new();
    let all = ALL.get_or_init(|| {
        json_lang::ALL
            .iter()
            .filter_map(|&language| {
                let schema = json_lang::of(language)?;
                let mut words = BTreeSet::new();
                shape_words(schema.root, &mut words, &mut Vec::new());
                Some((language, words))
            })
            .collect()
    });
    all.iter()
        .find(|(l, _)| *l == language)
        .map_or(&NONE, |(_, words)| words)
}

fn shape_words(shape: Shape, words: &mut BTreeSet<&'static str>, seen: &mut Vec<usize>) {
    // Schemas refer to themselves (a query inside `$and`, an expression
    // inside an expression): each part is walked once, known by address.
    let address = match shape {
        Shape::Object(object) => object as *const Object as usize,
        Shape::List(item) => item as *const Shape as usize,
        Shape::Tuple(items) | Shape::Either(items) => items.as_ptr() as usize,
        Shape::Command(commands) => commands.as_ptr() as usize,
        _ => return,
    };
    if seen.contains(&address) {
        return;
    }
    seen.push(address);
    match shape {
        Shape::Object(object) => {
            for key in object.keys {
                words.insert(key.name);
                shape_words(key.value, words, seen);
            }
            if let Some(other) = object.other {
                shape_words(*other.value, words, seen);
            }
        }
        Shape::List(item) => shape_words(*item, words, seen),
        Shape::Tuple(items) | Shape::Either(items) => {
            for item in items {
                shape_words(*item, words, seen);
            }
        }
        Shape::Command(commands) => {
            for command in commands {
                words.insert(command.name);
                shape_words(command.target, words, seen);
                for option in command.options {
                    words.insert(option.name);
                    shape_words(option.value, words, seen);
                }
            }
        }
        _ => {}
    }
}

fn json_into(value: &guard::json::Json, keys: &Keys<'_>, out: &mut String) {
    use guard::json::Json;
    match value {
        Json::String(_) => out.push_str("\"?\""),
        Json::Null | Json::Bool(_) | Json::Integer(_) | Json::Double(_) => out.push('?'),
        Json::Array(items) if items.iter().all(|v| !matches!(v, Json::Array(_) | Json::Object(_))) => {
            out.push_str(if items.is_empty() { "[]" } else { "[?]" });
        }
        Json::Array(items) => {
            out.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                json_into(item, keys, out);
            }
            out.push(']');
        }
        Json::Object(pairs) => {
            out.push('{');
            for (n, (key, item)) in pairs.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                if keys.kept(key) {
                    out.push_str(&serde_json::Value::String(key.clone()).to_string());
                } else {
                    out.push_str("\"?\"");
                }
                out.push(':');
                json_into(item, keys, out);
            }
            out.push('}');
        }
    }
}

/// Redis commands that set or carry a credential: `AUTH`, `HELLO ...
/// AUTH`, `ACL SETUSER`, `CONFIG SET requirepass`, `MIGRATE ... AUTH`.
/// They keep only their kind.
const REDIS_CREDENTIAL_COMMANDS: &[&str] = &["AUTH", "HELLO", "ACL", "CONFIG", "MIGRATE"];

/// A Redis command: its word, then `?` for each argument, key or value.
fn redis_shape(text: &str) -> Option<String> {
    let arguments = guard::redis::arguments(text).ok()?;
    let (command, rest) = arguments.split_first()?;
    let command = std::str::from_utf8(command).ok()?;
    redis_command(command)?;
    if REDIS_CREDENTIAL_COMMANDS
        .iter()
        .any(|c| c.eq_ignore_ascii_case(command))
    {
        return None;
    }
    Some(
        std::iter::once(command)
            .chain(rest.iter().map(|_| "?"))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// `word` when it is a Redis command gridpnt knows, which names no key or
/// value.
fn redis_command(word: &str) -> Option<&str> {
    crate::lsp::text::redis::lookup(word).map(|_| word)
}
