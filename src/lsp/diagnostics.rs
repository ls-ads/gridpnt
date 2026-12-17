//! Diagnostics: the guard's verdict on each statement, by the very
//! classifier `exec` checks statements with, so a statement gridpnt would
//! not run is marked in the editor before anyone tries. (EDIT-007)
//!
//! A statement the document's connection would refuse in read-only mode is
//! a warning, with the guard's reason. On a connection with `write = on`, a
//! write or structure change is information instead: it would run, after
//! the typed confirmation the TUI asks for (SAFE-006). MCP stays read-only
//! even on that connection (AGENT-002). Reads say nothing.

use std::ops::Range;

use super::analysis::Statement;
use super::context::{self, Context};
use super::service::{Diagnostic, Severity};
use super::statements;
use crate::guard::{self, Kind, QueryLanguage, Verdict};

/// The statements the language server finds in `text` and the guard's
/// verdict on each, exactly as its diagnostics read them. The guard corpus
/// checks these against the guard itself, case by case.
pub fn guard_verdicts(language: QueryLanguage, text: &str) -> Vec<(Range<usize>, Verdict)> {
    let from = context::directive(text).map_or(0, |directive| directive.line.end);
    statements::split(text, language, from)
        .into_iter()
        .map(|range| {
            let verdict = guard::classify_in(language, &text[range.clone()]);
            (range, verdict)
        })
        .collect()
}

/// The diagnostic for one statement, if the guard has anything to say.
pub fn for_statement(text: &str, statement: &Statement, context: &Context) -> Option<Diagnostic> {
    let verdict = &statement.verdict;
    let (severity, message) = match verdict.kind {
        Kind::Read | Kind::Empty => return None,
        Kind::Write | Kind::Ddl if context.write_enabled() => {
            let name = context.connection_name().unwrap_or("this connection");
            let mut message = format!(
                "{}: `{name}` has writes on, so gridpnt asks you to confirm before it runs. MCP agents cannot execute writes",
                verdict.reason
            );
            if verdict.missing_where {
                message.push_str("; with no WHERE it changes every row");
            }
            (Severity::Information, message)
        }
        Kind::Write | Kind::Ddl => (
            Severity::Warning,
            format!("refused in read-only mode: {}", verdict.reason),
        ),
        Kind::Session | Kind::Multiple | Kind::Unknown => (Severity::Warning, format!("refused: {}", verdict.reason)),
    };
    Some(Diagnostic {
        range: first_line(text, statement.range.clone()),
        severity,
        message,
        code: Some(code(verdict.kind).to_string()),
    })
}

/// Problems with how the document picks its context, such as a directive
/// naming a connection that does not exist.
pub fn for_context(context: &Context) -> Vec<Diagnostic> {
    context
        .notes
        .iter()
        .map(|note| Diagnostic {
            range: note.range.clone(),
            severity: if note.warning {
                Severity::Warning
            } else {
                Severity::Information
            },
            message: note.message.clone(),
            code: Some("context".into()),
        })
        .collect()
}

fn code(kind: Kind) -> &'static str {
    match kind {
        Kind::Read => "read",
        Kind::Write => "write",
        Kind::Ddl => "ddl",
        Kind::Session => "session",
        Kind::Multiple => "multiple",
        Kind::Empty => "empty",
        Kind::Unknown => "unknown",
    }
}

/// The first line of a statement, which is where its diagnostic goes, so
/// a long statement is not underlined from top to bottom.
fn first_line(text: &str, range: Range<usize>) -> Range<usize> {
    let end = text[range.clone()]
        .find(['\n', '\r'])
        .map_or(range.end, |at| range.start + at);
    range.start..end.max(range.start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::analysis::analyze;
    use crate::lsp::context::{ConnectionInfo, Inputs, resolve};
    use crate::lsp::dialect;

    fn diagnose(text: &str, write: bool) -> Vec<Diagnostic> {
        let launch = ConnectionInfo {
            name: "work".into(),
            dialect: dialect::by_name("postgres").unwrap(),
            write,
            store: None,
        };
        let context = resolve(&Inputs {
            text,
            uri: "file:///q.sql",
            language_id: "sql",
            session: None,
            launch: Some(&launch),
            connections: &[],
        });
        let analysis = analyze(text, &context, None);
        analysis
            .statements
            .iter()
            .filter_map(|s| for_statement(text, s, &context))
            .collect()
    }

    #[test]
    fn read_only_connections_warn_with_the_guards_reason() {
        let found = diagnose("SELECT 1;\nDELETE FROM t\nWHERE id = 1;\nVACUUM", false);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].severity, Severity::Warning);
        assert_eq!(found[0].message, "refused in read-only mode: DELETE changes data");
        assert_eq!(found[0].range, 10..23);
        assert!(found[1].message.starts_with("refused: VACUUM"));
    }

    #[test]
    fn writes_on_a_write_enabled_connection_are_information() {
        let found = diagnose("UPDATE t SET a = 1;\nSET search_path = x", true);
        assert_eq!(found[0].severity, Severity::Information);
        assert!(found[0].message.contains("with no WHERE"), "{}", found[0].message);
        // Session changes stay refused even with writes on.
        assert_eq!(found[1].severity, Severity::Warning);
    }

    #[test]
    fn the_directive_line_is_never_checked() {
        let text = "// gridpnt: dialect=postgres\nSELECT 1";
        let found = guard_verdicts(QueryLanguage::Sql, text);
        assert_eq!(found.len(), 1);
        assert!(found[0].1.allowed_read_only());
    }
}
