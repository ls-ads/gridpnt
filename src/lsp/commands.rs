//! Commands an editor can run through the server, the Run lens above each
//! statement, and the code action that offers another dialect.
//!
//! The language server never runs a statement itself. `gridpnt.run` hands
//! the statement to a running gridpnt through the editor hand-off
//! (EDIT-002, D-018), whose guard checks it again before anything runs and
//! whose pane shows the result.

use std::path::Path;

use serde_json::json;

use super::analysis::Statement;
use super::context::Context;
use super::dialect;
use super::service::{CodeAction, Command, Edit};
use super::sniff;
use crate::remote;

/// Pick the document's connection for this session: `[uri, name]`. With
/// only `[uri]`, answers the names it knows.
pub const USE_CONNECTION: &str = "gridpnt.useConnection";
/// Pick the document's dialect for this session: `[uri, dialect]`. With
/// only `[uri]`, answers the dialects it knows.
pub const USE_DIALECT: &str = "gridpnt.useDialect";
/// Send the statement at a position to a running gridpnt: `[uri,
/// position]`.
pub const RUN: &str = "gridpnt.run";

/// Every command, as the server advertises them.
pub const ALL: [&str; 3] = [USE_CONNECTION, USE_DIALECT, RUN];

/// Hand `statement` to the running gridpnt for `connection` (any single
/// one when there is no connection). `dir` overrides where running
/// instances are found, for tests.
pub fn run(statement: &str, connection: Option<&str>, dir: Option<&Path>) -> Result<(), String> {
    let to = connection.filter(|name| !name.is_empty());
    let sent = match dir {
        Some(dir) => remote::send_in(dir, statement, to),
        None => remote::send(statement, to),
    };
    sent.map_err(|reason| {
        if reason.starts_with("no running gridpnt") {
            format!(
                "{}. The language server does not run statements itself; Run hands them to a gridpnt pane.",
                reason.trim_end_matches('.')
            )
        } else {
            reason
        }
    })
}

/// The title of the Run lens.
pub fn lens_title(context: &Context) -> String {
    match context.connection_name().filter(|name| !name.is_empty()) {
        Some(name) => format!("▶ Run on {name}"),
        None => "▶ Run".to_string(),
    }
}

/// Code actions offering the dialect the statement looks written in, when
/// that is not the document's. Never applied without being chosen.
/// The first line that picks `dialect`. A connection the current directive
/// names stays, exactly as written: the action changes the dialect and
/// nothing else the user chose.
fn directive_for(text: &str, dialect: &dialect::Dialect) -> String {
    let connection = super::context::directive(text)
        .and_then(|found| found.connection)
        .map(|setting| format!("connection={} ", &text[setting.range]))
        .unwrap_or_default();
    format!("{} gridpnt: {connection}dialect={}", comment_for(dialect), dialect.id)
}

pub fn dialect_actions(uri: &str, text: &str, context: &Context, statement: Option<&Statement>) -> Vec<CodeAction> {
    let sample = statement.map_or(&text[context.body_start.min(text.len())..], |s| &*s.text);
    let Some(guessed) = sniff::guess(sample) else {
        return Vec::new();
    };
    if guessed.id == context.dialect.id {
        return Vec::new();
    }
    let directive = directive_for(text, guessed);
    let line_edit = match &context.directive {
        Some(line) => Edit {
            range: line.start..line.end - line_break_len(&text[line.clone()]),
            new_text: directive.clone(),
        },
        None => Edit {
            range: 0..0,
            new_text: format!("{directive}\n"),
        },
    };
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
