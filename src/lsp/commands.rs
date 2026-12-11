//! Commands an editor can run through the server, the Run lens above each
//! statement, and the code action that offers another dialect.
//!
//! The language server never runs a statement itself. `gridpnt.send` hands
//! the statement to a running gridpnt through the editor hand-off
//! (EDIT-002, D-018), whose guard checks it again before anything runs and
//! whose pane shows the result.
//!
//! Some answers carry more than an editor needs, for the Neovim plugin
//! (EDIT-011), which uses them to do what the protocol cannot: open a
//! gridpnt when none is running, write a choice into the directive, and
//! show or insert a catalog object found by workspace symbols.

use std::ops::Range;
use std::path::Path;

use serde_json::json;

use super::analysis::Statement;
use super::catalog::{Fetch, View};
use super::context::{Choice, Context, Setting};
use super::dialect::{self, Engine};
use super::service::{CodeAction, Command, Edit};
use super::sniff;
use super::sql::catalog::{Lookup, object_card};
use crate::backend::NodeKind;
use crate::remote;

/// Pick the document's connection for this session: `[uri, name]`. With
/// only `[uri]`, answers the names it knows and the one in use.
pub const USE_CONNECTION: &str = "gridpnt.useConnection";
/// Pick the document's dialect for this session: `[uri, dialect]`. With
/// only `[uri]`, answers the dialects it knows and the one in use.
pub const USE_DIALECT: &str = "gridpnt.useDialect";
/// Send the statement at a position, or the text of a range, to a running
/// gridpnt: `[uri, position]` or `[uri, range]`.
pub const SEND: &str = "gridpnt.send";
/// The old name of `gridpnt.send`, still accepted for editor settings
/// written before the datapnt convention kept `run` for executing (D-058).
pub const SEND_OLD_NAME: &str = "gridpnt.run";
/// Describe a catalog object a workspace symbol found: `[catalog URI]`.
pub const DESCRIBE: &str = "gridpnt.describe";

/// Every command, as the server advertises them.
pub const ALL: [&str; 4] = [USE_CONNECTION, USE_DIALECT, SEND, DESCRIBE];

/// Why `send` sent nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotSent {
    pub reason: String,
    /// No gridpnt is running for the connection, so opening one would let
    /// the statement through. The Neovim plugin offers to.
    pub nothing_running: bool,
}

/// Hand `statement` to the running gridpnt for `connection` (any single
/// one when there is no connection). `dir` overrides where running
/// instances are found, for tests.
pub fn send(statement: &str, connection: Option<&str>, dir: Option<&Path>) -> Result<(), NotSent> {
    let to = connection.filter(|name| !name.is_empty());
    let sent = match dir {
        Some(dir) => remote::send_in(dir, statement, to),
        None => remote::send(statement, to),
    };
    sent.map_err(|reason| {
        // `remote` says this, and only this, when no instance matched.
        if reason.starts_with("no running gridpnt") {
            NotSent {
                reason: format!(
                    "{}. The language server does not run statements itself; Run hands them to a gridpnt pane.",
                    reason.trim_end_matches('.')
                ),
                nothing_running: true,
            }
        } else {
            NotSent {
                reason,
                nothing_running: false,
            }
        }
    })
}

/// What a selection runs: the text of `range` past the directive line,
/// without the blank space around it. `None` when that leaves nothing.
pub fn selection(text: &str, range: Range<usize>, body_start: usize) -> Option<&str> {
    let start = range.start.max(body_start).min(text.len());
    let end = range.end.min(text.len()).max(start);
    let selected = text[start..end].trim();
    (!selected.is_empty()).then_some(selected)
}

/// The edit that writes what was chosen for a document this session into
/// its directive, so the choice outlives the session: the first line
/// rewritten, or a new first line. The line says what the session uses: a
/// connection chosen without a dialect drops the directive's dialect,
/// since the connection brings its own; whatever was not chosen stays as
/// the directive wrote it. `None` when nothing was chosen.
pub fn directive_edit(text: &str, choice: &Choice, context: &Context) -> Option<Edit> {
    if choice.connection.is_none() && choice.dialect.is_none() {
        return None;
    }
    let existing = super::context::directive(text);
    // A setting of the directive as it is written, quotes and all.
    let as_written = |setting: Option<&Setting>| setting.map(|found| text[found.range.clone()].to_string());
    let connection = match &choice.connection {
        Some(name) => Some(quote_value(name)),
        None => as_written(existing.as_ref().and_then(|found| found.connection.as_ref())),
    };
    let dialect = match (choice.dialect, &choice.connection) {
        (Some(dialect), _) => Some(dialect.id.to_string()),
        // The connection chosen brings its own dialect.
        (None, Some(_)) => None,
        (None, None) => as_written(existing.as_ref().and_then(|found| found.dialect.as_ref())),
    };
    let line = directive_line(context.dialect, connection.as_deref(), dialect.as_deref());
    Some(first_line_edit(text, context.directive.as_ref(), line))
}

/// A directive value as the directive reads it back: in double quotes when
/// it holds a space or a comma.
fn quote_value(value: &str) -> String {
    if value.contains([' ', '\t', ',']) {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

/// A directive line in `dialect`'s comment syntax. `connection` and
/// `dialect_id` are written as given, quotes and all.
fn directive_line(dialect: &dialect::Dialect, connection: Option<&str>, dialect_id: Option<&str>) -> String {
    let mut line = format!("{} gridpnt:", comment_for(dialect));
    if let Some(connection) = connection {
        line.push_str(&format!(" connection={connection}"));
    }
    if let Some(id) = dialect_id {
        line.push_str(&format!(" dialect={id}"));
    }
    line
}

/// Put `line` first: in place of the directive line when there is one
/// (keeping its line break), else above the first line.
fn first_line_edit(text: &str, directive: Option<&Range<usize>>, line: String) -> Edit {
    match directive {
        Some(found) => Edit {
            range: found.start..found.end - line_break_len(&text[found.clone()]),
            new_text: line,
        },
        None => Edit {
            range: 0..0,
            new_text: format!("{line}\n"),
        },
    }
}

/// A catalog object, as `gridpnt.describe` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    /// What to write in a query to name it: the dotted path of a table,
    /// view, schema or catalog in a SQL dialect, as completion inserts it;
    /// a column's own name; and in other languages the object's name.
    pub name: String,
    /// What the catalog holds about it, as hover shows it.
    pub markdown: String,
}

/// Describe the object at `path` in `connection`'s catalog, from the cache
/// or, for a connection the server may open, a short fetch as hover makes.
pub fn describe(view: &View, connection: &str, dialect: &dialect::Dialect, path: &[String]) -> Option<Described> {
    let (last, _) = path.split_last()?;
    let lookup = Lookup::new(view, Fetch::Always);
    let kind = lookup.node(path).map(|node| node.kind);
    let name = if dialect.engine == Engine::Sql && kind != Some(NodeKind::Column) {
        path.join(".")
    } else {
        last.clone()
    };
    let markdown = object_card(&lookup, path)
        .unwrap_or_else(|| format!("`{}` is not in the cached catalog of `{connection}`.", path.join(".")));
    Some(Described { name, markdown })
}

/// The title of the Run lens.
pub fn lens_title(context: &Context) -> String {
    match context.connection_name().filter(|name| !name.is_empty()) {
        Some(name) => format!("▶ Run on {name}"),
        None => "▶ Run".to_string(),
    }
}

/// The first line that picks `dialect`. A connection the current directive
/// names stays, exactly as written: the action changes the dialect and
/// nothing else the user chose.
fn directive_for(text: &str, dialect: &dialect::Dialect) -> String {
    let connection = super::context::directive(text)
        .and_then(|found| found.connection)
        .map(|setting| text[setting.range].to_string());
    directive_line(dialect, connection.as_deref(), Some(dialect.id))
}

/// Code actions offering the dialect the statement looks written in, when
/// that is not the document's. Never applied without being chosen.
pub fn dialect_actions(uri: &str, text: &str, context: &Context, statement: Option<&Statement>) -> Vec<CodeAction> {
    let sample = statement.map_or(&text[context.body_start.min(text.len())..], |s| &*s.text);
    let Some(guessed) = sniff::guess(sample) else {
        return Vec::new();
    };
    if guessed.id == context.dialect.id {
        return Vec::new();
    }
    let directive = directive_for(text, guessed);
    let line_edit = first_line_edit(text, context.directive.as_ref(), directive.clone());
    vec![
        CodeAction {
            title: format!("Use {} for this document", guessed.name),
            kind: "refactor",
            edits: Vec::new(),
            command: Some(Command {
                title: format!("Use {}", guessed.name),
                command: USE_DIALECT.into(),
                arguments: vec![json!(uri), json!(guessed.id)],
            }),
        },
        CodeAction {
            title: format!("Write `{directive}` on the first line"),
            kind: "refactor",
            edits: vec![line_edit],
            command: None,
        },
    ]
}

fn line_break_len(line: &str) -> usize {
    if line.ends_with("\r\n") {
        2
    } else if line.ends_with('\n') {
        1
    } else {
        0
    }
}

/// How a directive comment starts in a dialect: its own line comment, or
/// `//` for languages without comments.
pub fn comment_for(dialect: &dialect::Dialect) -> &'static str {
    use crate::guard::QueryLanguage as L;
    match dialect.language {
        L::Sql | L::Cql | L::PartiQl | L::InfluxQl | L::Solr => "--",
        L::PromQl | L::LogQl | L::LogsQl | L::LogsInsights | L::Spl | L::Sparql => "#",
        _ => "//",
    }
}

/// The names `gridpnt.useDialect` accepts, for an editor's picker.
pub fn dialect_names() -> Vec<serde_json::Value> {
    dialect::DIALECTS
        .iter()
        .map(|d| json!({ "id": d.id, "name": d.name }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::context::{Inputs, resolve};

    #[test]
    fn a_statement_in_another_language_offers_its_dialect() {
        let text = "MATCH (n) RETURN n";
        let context = resolve(&Inputs {
            text,
            uri: "file:///q.sql",
            language_id: "sql",
            session: None,
            launch: None,
            connections: &[],
        });
        let actions = dialect_actions("file:///q.sql", text, &context, None);
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0].command.as_ref().unwrap().arguments[1], "cypher");
        assert_eq!(actions[1].edits[0].new_text, "// gridpnt: dialect=cypher\n");
    }

    #[test]
    fn rewriting_the_directive_keeps_its_connection() {
        let text = "-- gridpnt: connection=\"night shift\"\nMATCH (n) RETURN n";
        let context = resolve(&Inputs {
            text,
            uri: "file:///q.sql",
            language_id: "sql",
            session: None,
            launch: None,
            connections: &[],
        });
        let actions = dialect_actions("file:///q.sql", text, &context, None);
        let edit = &actions[1].edits[0];
        assert_eq!(edit.new_text, "// gridpnt: connection=\"night shift\" dialect=cypher");
        assert_eq!(edit.range, 0..text.find('\n').unwrap());
    }

    fn context_of(text: &str, session: Option<&Choice>) -> Context {
        let connections = [crate::lsp::context::ConnectionInfo {
            name: "night shift".into(),
            dialect: dialect::by_name("postgres").unwrap(),
            write: false,
            store: None,
        }];
        resolve(&Inputs {
            text,
            uri: "file:///q.sql",
            language_id: "sql",
            session,
            launch: None,
            connections: &connections,
        })
    }

    #[test]
    fn a_selection_runs_its_text_past_the_directive() {
        let text = "-- gridpnt: connection=work\nSELECT 1;\n  SELECT 2  \n";
        let body = text.find("SELECT").unwrap();
        assert_eq!(selection(text, 0..text.len(), body), Some("SELECT 1;\n  SELECT 2"));
        let second = text.rfind("SELECT").unwrap();
        assert_eq!(selection(text, second..second + 8, body), Some("SELECT 2"));
        assert_eq!(selection(text, 0..body, body), None);
        assert_eq!(selection(text, text.len()..text.len() + 9, body), None);
    }

    #[test]
    fn a_choice_is_written_into_the_directive_as_the_session_uses_it() {
        let choose = |text: &str, connection: Option<&str>, dialect_id: Option<&str>| {
            let choice = Choice {
                connection: connection.map(str::to_string),
                dialect: dialect_id.and_then(dialect::by_name),
            };
            let context = context_of(text, Some(&choice));
            directive_edit(text, &choice, &context).map(|edit| (edit.range, edit.new_text))
        };
        // No directive yet: a new first line, quoting a name with a space.
        assert_eq!(
            choose("SELECT 1", Some("night shift"), None),
            Some((0..0, "-- gridpnt: connection=\"night shift\"\n".to_string()))
        );
        // A connection chosen alone drops the old dialect: it brings its own.
        let text = "-- gridpnt: dialect=duckdb\r\nSELECT 1";
        assert_eq!(
            choose(text, Some("night shift"), None),
            Some((0..26, "-- gridpnt: connection=\"night shift\"".to_string()))
        );
        // A dialect chosen alone keeps the connection as it was written.
        let text = "-- gridpnt: connection=\"night shift\"\nMATCH (n) RETURN n";
        assert_eq!(
            choose(text, None, Some("cypher")),
            Some((
                0..36,
                "// gridpnt: connection=\"night shift\" dialect=cypher".to_string()
            ))
        );
        assert_eq!(choose("SELECT 1", None, None), None);
    }

    #[test]
    fn nothing_is_offered_when_the_dialect_already_fits() {
        let text = "-- gridpnt: dialect=tsql\nSELECT TOP 5 * FROM t";
        let context = resolve(&Inputs {
            text,
            uri: "file:///q.sql",
            language_id: "sql",
            session: None,
            launch: None,
            connections: &[],
        });
        assert!(dialect_actions("file:///q.sql", text, &context, None).is_empty());
    }
}
