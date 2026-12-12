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
//!   and so does every key but an operator and a field the catalog
//!   already knows for the collection read, since a key can be a value
//!   too (a map keyed by e-mail address);
//! - a Redis command, read by the guard's own reader: the command word
//!   stays, each argument is `?`;
//! - an A1 cell range, which holds no value, when the guard reads it as one.
//!
//! Some statements keep only their kind even where their literals can be
//! read, because a bare word or a quoted name in them may be the value: a
//! statement that sets or carries a credential (a password, a secret, a
//! key, a token), and data loaded inline rather than as a `VALUES` list.
//!
//! Everything else keeps only its kind: the first keyword or command word
//! and its length, such as `SELECT (63 characters)`.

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
        L::Sql if MASKED_SQL.contains(&dialect.id) => sql_shape(dialect.id, text),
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
/// and its length in characters.
fn kind_only(language: L, text: &str) -> String {
    let count = text.chars().count();
    let length = format!("({count} character{})", if count == 1 { "" } else { "s" });
    match first_word(language, text) {
        Some(word) => format!("{word} {length}"),
        None => length,
    }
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
        L::Redis => {
            let word = rest.split_whitespace().next()?;
            return redis_command(word).map(str::to_string);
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

/// A SQL statement with every string and number replaced by `?` and its
/// comments left out, or `None` when either lexer finds anything it cannot
/// be sure of.
fn sql_shape(id: &str, text: &str) -> Option<String> {
    if guard::pieces(text).refused.is_some() {
        return None;
    }
    let profile = dialects::profile(id);
    let double_quote_strings = DOUBLE_QUOTE_STRINGS.contains(&id);
    let mut parts = Vec::new();
    // The words of each statement, upper-cased, to tell what it does.
    let mut statements: Vec<Vec<String>> = vec![Vec::new()];
    let mut at = 0;
    for lexeme in lexer::lex_with(text, &profile.lexing, profile.grammar) {
        let piece = text.get(at..at + lexeme.len)?;
        at += lexeme.len;
        let part = match sql_part(lexeme.kind, piece)? {
            Part::Kept(name) if double_quote_strings && name.starts_with('"') => Part::Value,
            part => part,
        };
        match lexeme.kind {
            SyntaxKind::SEPARATOR if piece == ";" => statements.push(Vec::new()),
            sql::IDENT | sql::KEYWORD | sql::SOFT_KEYWORD | sql::FUNCTION_NAME | sql::TYPE_WORD => {
                statements.last_mut()?.push(piece.to_ascii_uppercase());
            }
            _ => {}
        }
        parts.push(part);
    }
    if statements
        .iter()
        .any(|words| carries_credential(words) || loads_inline(words))
    {
        return None;
    }
    Some(render(&parts))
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
    /// Whether `key` is an operator (`$` and a name, or a key the language
    /// defines) or a field the catalog knows, alone or as a dotted path of
    /// known fields. Any other key may be a value.
    fn kept(&self, key: &str) -> bool {
        let operator = key
            .strip_prefix('$')
            .is_some_and(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        operator
            || self.words.contains(key)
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
