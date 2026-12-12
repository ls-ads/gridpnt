//! The language server's formatting and checks, outside an editor: what
//! `gridpnt query format` and `query check` (`format_query`, `check_query`)
//! answer, by the very code an editor's requests run (IFACE-003).
//!
//! Names are judged against the catalog gridpnt has already read and
//! cached for the connection; nothing here asks the database.

use std::ops::Range;

use super::analysis;
use super::catalog::View;
use super::context::{self, ConnectionInfo, Inputs};
use super::diagnostics;
use super::dialect::Dialect;
use super::document::Document;
use super::service::{self, Cancel, Diagnostic, Edit, Query, Severity};

/// One statement's text and where it would run.
pub struct Statement<'a> {
    pub text: &'a str,
    pub dialect: &'static Dialect,
    /// The connection it is checked for, if any, with its name and writes.
    pub connection: Option<ConnectionInfo>,
    pub catalog: View,
}

/// A problem found, as the editor would underline it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Where it starts, counted from 1.
    pub line: usize,
    pub column: usize,
    pub severity: &'static str,
    pub message: String,
    pub code: Option<String>,
}

/// The statement as the language server formats it.
pub fn format(statement: &Statement<'_>) -> String {
    with_query(statement, |q| {
        let service = service::for_dialect(q.context.dialect);
        apply(statement.text, service.format(q, None))
    })
}

/// Every problem the language server marks in the statement: the guard's
/// verdicts, syntax errors and unknown names, in the order they appear.
pub fn check(statement: &Statement<'_>) -> Vec<Problem> {
    with_query(statement, |q| {
        let mut found = diagnostics::for_context(q.context);
        found.extend(
            q.analysis
                .statements
                .iter()
                .filter_map(|s| diagnostics::for_statement(statement.text, s, q.context)),
        );
        found.extend(service::for_dialect(q.context.dialect).diagnostics(q));
        found.sort_by_key(|d| (d.range.start, d.range.end));
        found.iter().map(|d| problem(statement.text, d)).collect()
    })
}

fn with_query<T>(statement: &Statement<'_>, answer: impl FnOnce(&Query<'_>) -> T) -> T {
    let inputs = Inputs {
        text: statement.text,
        uri: "",
        language_id: statement.dialect.id,
        session: None,
        launch: statement.connection.as_ref(),
        connections: &[],
    };
    let mut context = context::resolve(&inputs);
    if statement.connection.is_none() {
        context.dialect = statement.dialect;
    }
    let document = Document::new("gridpnt:statement", statement.dialect.id, 0, statement.text.to_string());
    let analysis = analysis::analyze(statement.text, &context, None);
    let cancel = Cancel::default();
    let q = Query {
        document: &document,
        analysis: &analysis,
        context: &context,
        catalog: &statement.catalog,
        cancel: &cancel,
    };
    answer(&q)
}

/// `text` with `edits` made, last first so earlier offsets hold.
fn apply(text: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.range.start));
    let mut out = text.to_string();
    for edit in edits {
        let Range { start, end } = edit.range;
        if start <= end && end <= out.len() && out.is_char_boundary(start) && out.is_char_boundary(end) {
            out.replace_range(start..end, &edit.new_text);
        }
    }
    out
}

fn problem(text: &str, d: &Diagnostic) -> Problem {
    let before = &text[..d.range.start.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |rest| rest.chars().count()) + 1;
    Problem {
        line,
        column,
        severity: match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Information => "information",
            Severity::Hint => "hint",
        },
        message: d.message.clone(),
        code: d.code.clone(),
    }
}
