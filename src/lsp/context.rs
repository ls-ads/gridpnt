//! Which connection, language and dialect a document is in. (EDIT-006,
//! D-052)
//!
//! Each step fills only what the steps before it left open:
//!
//! 1. what was picked for the document since the server started, with the
//!    `gridpnt.useConnection` and `gridpnt.useDialect` commands;
//! 2. a `gridpnt:` directive on the document's first line;
//! 3. the connection `gridpnt lsp <target>` was started with;
//! 4. the file's extension, when its language or dialect has one (`.cypher`,
//!    `.kql`, `.pgsql`, ...), or else the editor's name for the language;
//! 5. generic SQL.
//!
//! A connection brings its dialect. The launch target is skipped for a
//! document whose dialect, from steps 1, 2 or 4, is another query language,
//! since that connection could not run it: a `.cypher` file opened under
//! `gridpnt lsp pgwork` is Cypher with no connection, not PostgreSQL.
//! When the text looks like another dialect, gridpnt suggests that dialect
//! as a code action; the dialect only changes if the user takes it.
//!
//! The directive is a comment in the document's own syntax:
//!
//! ```text
//! -- gridpnt: connection=work
//! // gridpnt: dialect=cypher
//! # gridpnt: connection=metrics dialect=metricsql
//! ```
//!
//! Languages without comments (the JSON languages, Redis commands, A1
//! ranges and SOQL) write it after `//` all the same, as JSON-with-comments
//! files do. The directive line is never part of a statement: diagnostics,
//! Run and every request start on the line below it, so no database is
//! ever sent it, and `gridpnt send` drops it too.

use std::ops::Range;

use super::dialect::{self, Dialect};
use super::uri;
use crate::guard::QueryLanguage;

/// What the directive comment may start with.
const OPENERS: [&str; 4] = ["--", "//", "#", "```"];

/// A connection the language server knows by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub name: String,
    pub dialect: &'static Dialect,
    /// `write = on` in `connections.ini`: writes are confirmed, not refused.
    pub write: bool,
    /// Which of the databases that share its dialect it is, where the
    /// language server answers differently for each: the vector store
    /// (`dialect::store_for_connection`).
    pub store: Option<&'static str>,
}

/// A choice made for one document this session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub connection: Option<String>,
    pub dialect: Option<&'static Dialect>,
}

/// Something about the context the user should hear of, such as a
/// directive naming a connection that does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub range: Range<usize>,
    pub message: String,
    /// A warning rather than information.
    pub warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    pub connection: Option<ConnectionInfo>,
    pub dialect: &'static Dialect,
    /// The directive line, line break included.
    pub directive: Option<Range<usize>>,
    /// Where statements may start: past the directive line.
    pub body_start: usize,
    /// How the dialect was chosen, for hover and logs.
    pub chosen_by: &'static str,
    pub notes: Vec<Note>,
}

impl Context {
    /// The language whose guard checks this document's statements: the
    /// connection's, since that is where they would run.
    pub fn guard_language(&self) -> QueryLanguage {
        self.connection
            .as_ref()
            .map_or(self.dialect.language, |connection| connection.dialect.language)
    }

    /// Whether the connection runs confirmed writes (`write = on`).
    pub fn write_enabled(&self) -> bool {
        self.connection.as_ref().is_some_and(|connection| connection.write)
    }

    pub fn connection_name(&self) -> Option<&str> {
        self.connection.as_ref().map(|connection| connection.name.as_str())
    }
}

/// What a document says about its own context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directive {
    /// The whole first line, line break included.
    pub line: Range<usize>,
    pub connection: Option<Setting>,
    pub dialect: Option<Setting>,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub value: String,
    /// Where the value is written.
    pub range: Range<usize>,
}

/// The directive on the first line of `text`, if there is one.
pub fn directive(text: &str) -> Option<Directive> {
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let line_end = text[bom..].find('\n').map_or(text.len(), |at| bom + at + 1);
    let line = text[bom..line_end].trim_end_matches(['\n', '\r']);
    let body = line.trim_start();
    let opener = OPENERS.iter().find(|opener| body.starts_with(**opener))?;
    let after = body[opener.len()..].trim_start();
    if !after
        .get(..8)
        .is_some_and(|marker| marker.eq_ignore_ascii_case("gridpnt:"))
    {
        return None;
    }
    let mut settings_text = &after[8..];
    if *opener == "```" {
        settings_text = settings_text.trim_end().trim_end_matches("```");
    }
    // Every piece above is a slice of `text`, so this is where the settings
    // start in the document.
    let start_of_settings = settings_text.as_ptr() as usize - text.as_ptr() as usize;
    let mut found = Directive {
        line: 0..line_end,
        connection: None,
        dialect: None,
        notes: Vec::new(),
    };
    for (offset, word) in words(settings_text) {
        let range = start_of_settings + offset..start_of_settings + offset + word.len();
        let Some((key, value)) = word.split_once('=') else {
            found.notes.push(Note {
                range,
                message: format!("`{word}` is not a setting; write connection=<name> or dialect=<name>"),
                warning: true,
            });
            continue;
        };
        let value = value.trim_matches('"').to_string();
        let value_range = range.end - word.len() + key.len() + 1..range.end;
        let setting = Some(Setting {
            value: value.clone(),
            range: value_range,
        });
        match key.to_ascii_lowercase().as_str() {
            _ if value.is_empty() => found.notes.push(Note {
                range,
                message: format!("`{key}` needs a value"),
                warning: true,
            }),
            "connection" => found.connection = setting,
            "dialect" | "language" => found.dialect = setting,
            _ => found.notes.push(Note {
                range,
                message: format!("unknown setting `{key}`; gridpnt reads connection=<name> and dialect=<name>"),
                warning: true,
            }),
        }
    }
    if found.connection.is_none() && found.dialect.is_none() && found.notes.is_empty() {
        found.notes.push(Note {
            range: bom..bom + line.len(),
            message: "write connection=<name> or dialect=<name> after `gridpnt:`".into(),
            warning: true,
        });
    }
    Some(found)
}

/// The settings of a directive: words separated by spaces or commas, a
/// double-quoted value keeping its spaces, with where each word starts.
fn words(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b' ' | b'\t' | b',') {
            i += 1;
            continue;
        }
        let start = i;
        let mut quoted = false;
        while i < bytes.len() && (quoted || !matches!(bytes[i], b' ' | b'\t' | b',')) {
            if bytes[i] == b'"' {
                quoted = !quoted;
            }
            i += 1;
        }
        out.push((start, &text[start..i]));
    }
    out
}

/// Everything `resolve` looks at.
pub struct Inputs<'a> {
    pub text: &'a str,
    pub uri: &'a str,
    pub language_id: &'a str,
    pub session: Option<&'a Choice>,
    pub launch: Option<&'a ConnectionInfo>,
    pub connections: &'a [ConnectionInfo],
}

/// The context of one document, by the steps in the module documentation.
pub fn resolve(inputs: &Inputs<'_>) -> Context {
    let known = |name: &str| {
        inputs
            .connections
            .iter()
            .chain(inputs.launch)
            .find(|connection| connection.name == name)
            .cloned()
    };
    let mut notes = Vec::new();
    let directive = directive(inputs.text);

    // What the directive names, if it names something that exists.
    let mut directive_connection = None;
    let mut directive_dialect = None;
    if let Some(found) = &directive {
        notes.extend(found.notes.iter().cloned());
        if let Some(setting) = &found.connection {
            match known(&setting.value) {
                Some(connection) => directive_connection = Some(connection),
                None => notes.push(Note {
                    range: setting.range.clone(),
                    message: format!(
                        "no connection is called `{}`; add it to connections.ini or fix the name",
                        setting.value
                    ),
                    warning: true,
                }),
            }
        }
        if let Some(setting) = &found.dialect {
            match dialect::by_name(&setting.value) {
                Some(dialect) => directive_dialect = Some(dialect),
                None => notes.push(Note {
                    range: setting.range.clone(),
                    message: format!(
                        "no dialect is called `{}`; try one of {}",
                        setting.value,
                        dialect::DIALECTS.iter().map(|d| d.id).collect::<Vec<_>>().join(", ")
                    ),
                    warning: true,
                }),
            }
        }
    }
    let session_connection = inputs
        .session
        .and_then(|choice| choice.connection.as_deref())
        .and_then(known);
    let session_dialect = inputs.session.and_then(|choice| choice.dialect);

    // Steps 1 and 2: what the user chose.
    let chosen_connection = session_connection.clone().or(directive_connection.clone());
    let chosen_dialect = session_dialect
        .map(|d| (d, "chosen this session"))
        .or_else(|| session_connection.as_ref().map(|c| (c.dialect, "chosen this session")))
        .or_else(|| directive_dialect.map(|d| (d, "directive")))
        .or_else(|| directive_connection.as_ref().map(|c| (c.dialect, "directive")));

    // Step 4: what the file says about itself.
    let named = uri::extension(inputs.uri)
        .and_then(|extension| dialect::for_extension(&extension))
        .or_else(|| dialect::for_language_id(inputs.language_id));

    // Step 3: the launch target, unless the document is another language.
    let launch = inputs.launch.filter(|launch| {
        let language = chosen_dialect.map(|(d, _)| d).or(named).map(|d| d.language);
        language.is_none_or(|language| language == launch.dialect.language)
    });

    let (dialect, chosen_by) = match (chosen_dialect, launch, named) {
        (Some(chosen), _, _) => chosen,
        (None, Some(launch), _) => (launch.dialect, "launch target"),
        (None, None, Some(named)) => (named, "file name"),
        (None, None, None) => (dialect::generic(), "default"),
    };
    let connection = chosen_connection.or_else(|| launch.cloned());

    if let Some(connection) = &connection
        && connection.dialect.language != dialect.language
    {
        notes.push(Note {
            range: directive.as_ref().map_or(0..0, |d| d.line.clone()),
            message: format!(
                "this document is {} but connection `{}` runs {}, so its statements are checked as {}",
                dialect.name, connection.name, connection.dialect.name, connection.dialect.name
            ),
            warning: false,
        });
    }

    let directive_line = directive.map(|d| d.line);
    Context {
        body_start: directive_line.as_ref().map_or(0, |line| line.end),
        directive: directive_line,
        connection,
        dialect,
        chosen_by,
        notes,
    }
}

/// `text` without its directive line, for `gridpnt send`.
pub fn strip_directive(text: &str) -> &str {
    match directive(text) {
        Some(found) => &text[found.line.end..],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(name: &str, dialect: &str) -> ConnectionInfo {
        ConnectionInfo {
            name: name.into(),
            dialect: dialect::by_name(dialect).unwrap(),
            write: false,
            store: None,
        }
    }

    fn resolve_with(text: &str, uri: &str, session: Option<&Choice>, launch: Option<&ConnectionInfo>) -> Context {
        let connections = [connection("work", "postgres"), connection("graph", "cypher")];
        resolve(&Inputs {
            text,
            uri,
            language_id: "",
            session,
            launch,
            connections: &connections,
        })
    }

    #[test]
    fn directives_are_read_in_each_comment_syntax() {
        for text in [
            "-- gridpnt: connection=work\nSELECT 1",
            "// gridpnt: connection=work",
            "  # GRIDPNT:   connection=work  ",
            "```gridpnt: connection=work```",
        ] {
            let found = directive(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(found.connection.unwrap().value, "work", "{text}");
            assert!(found.notes.is_empty(), "{text}");
        }
        let both = directive("-- gridpnt: connection=\"my work\", dialect=duckdb\r\nSELECT 1").unwrap();
        assert_eq!(both.connection.as_ref().unwrap().value, "my work");
        assert_eq!(both.dialect.as_ref().unwrap().value, "duckdb");
        assert_eq!(both.line, 0..50);
        let text = "-- gridpnt: dialect=duckdb\n";
        let range = directive(text).unwrap().dialect.unwrap().range;
        assert_eq!(&text[range], "duckdb");
        assert!(directive("SELECT 1 -- gridpnt: connection=work").is_none());
        assert!(directive("-- a note\n-- gridpnt: connection=work").is_none());
        assert_eq!(strip_directive("-- gridpnt: dialect=mysql\nSELECT 1"), "SELECT 1");
    }

    #[test]
    fn bad_directives_are_explained() {
        let found = directive("-- gridpnt: connexion=work loose").unwrap();
        assert_eq!(found.notes.len(), 2);
        let context = resolve_with(
            "-- gridpnt: connection=nope dialect=klingon\n",
            "file:///q.sql",
            None,
            None,
        );
        assert_eq!(context.notes.len(), 2);
        assert!(context.notes[0].message.contains("`nope`"));
        assert_eq!(context.dialect.id, "generic");
        assert_eq!(context.body_start, 44);
    }

    #[test]
    fn the_order_is_session_then_directive_then_launch_then_extension() {
        let launch = connection("orders.db", "sqlite");
        let session = Choice {
            connection: None,
            dialect: dialect::by_name("tsql"),
        };
        // Session beats directive.
        let both = resolve_with(
            "-- gridpnt: dialect=mysql\n",
            "file:///q.sql",
            Some(&session),
            Some(&launch),
        );
        assert_eq!(both.dialect.id, "tsql");
        assert_eq!(both.chosen_by, "chosen this session");
        // The launch target still supplies the connection for SQL.
        assert_eq!(both.connection_name(), Some("orders.db"));
        // Directive beats the launch target.
        let directive = resolve_with("-- gridpnt: connection=work\n", "file:///q.sql", None, Some(&launch));
        assert_eq!(
            (directive.connection_name(), directive.dialect.id),
            (Some("work"), "postgres")
        );
        // The launch target beats the extension.
        let launched = resolve_with("SELECT 1", "file:///q.pgsql", None, Some(&launch));
        assert_eq!(
            (launched.connection_name(), launched.dialect.id),
            (Some("orders.db"), "sqlite")
        );
        // ...unless the extension names another language.
        let cypher = resolve_with("MATCH (n) RETURN n", "file:///q.cypher", None, Some(&launch));
        assert_eq!((cypher.connection_name(), cypher.dialect.id), (None, "cypher"));
        // Nothing at all: generic SQL.
        let plain = resolve_with("SELECT 1", "untitled:Untitled-1", None, None);
        assert_eq!((plain.dialect.id, plain.chosen_by), ("generic", "default"));
    }

    #[test]
    fn a_dialect_of_another_language_is_noted_and_the_connection_guards() {
        let context = resolve_with(
            "// gridpnt: connection=work dialect=cypher\n",
            "file:///q.txt",
            None,
            None,
        );
        assert_eq!(context.dialect.id, "cypher");
        assert_eq!(context.guard_language(), QueryLanguage::Sql);
        assert_eq!(context.notes.len(), 1);
        assert!(!context.notes[0].warning);
    }
}
