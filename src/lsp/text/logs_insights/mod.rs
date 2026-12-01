//! The Logs Insights language service, for Amazon CloudWatch Logs.
//! (EDIT-005, D-052)
//!
//! - `lexer`, `parser`: commands joined by `|`, and their expressions.
//! - `complete`, `format`, `docs`: completion, layout, and the commands,
//!   functions and built-in fields.
//!
//! A CloudWatch Logs connection's catalog lists log groups (with their
//! class and stored size), and under each the fields Logs Insights found
//! in its recent events. The `-- log groups:` line names the groups a
//! query reads; completion offers them, hover describes them, and a name
//! the cache does not have is flagged.

mod complete;
pub mod docs;
mod format;
pub mod lexer;
pub mod parser;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::sync::Arc;

use crate::backend::NodeKind;
use crate::guard::QueryLanguage;
use crate::lsp::features::{KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint, LanguageService, Query,
    Severity, SignatureHelp,
};
use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{At, Bias, Element, Node, SyntaxKind, Token};
use crate::lsp::text::binding::{self, Bindings};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header::{self, Kind};
use crate::lsp::text::kinds::{
    ARGS, CALL, CLAUSE, COMMA, DURATION, FIELD, FUNCTION, KEYWORD, LIST, OPERATOR, PAREN, REGEX, VARIABLE,
};
use crate::lsp::text::printer;
use crate::lsp::text::promql;
use crate::lsp::text::support::{self, Problem, Unknown, code};

pub static LOGS_INSIGHTS_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (FUNCTION, TokenType::Function),
        (FIELD, TokenType::Property),
        (VARIABLE, TokenType::Variable),
        (OPERATOR, TokenType::Operator),
        (REGEX, TokenType::Regexp),
        (DURATION, TokenType::Number),
        (SyntaxKind::QUOTED_NAME, TokenType::Property),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, ARGS, PAREN, LIST],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// The most log groups the CloudWatch backend lists; a listing that long
/// may be cut off, so names are not judged against it.
const LISTING_CAP: usize = 10_000;

/// A field as Logs Insights reads it: a backquoted name without its quotes.
pub fn unquote(text: &str) -> String {
    match text.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
        Some(inner) => inner.to_string(),
        None => text.to_string(),
    }
}

/// A field as Logs Insights writes it: bare when it is a plain name, else
/// in backquotes.
fn spell(name: &str) -> Result<String, String> {
    let mut chars = name.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '@')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@'));
    if plain {
        Ok(name.to_string())
    } else if name.contains('`') {
        Err(format!("{} cannot be written as a field name", code(name)))
    } else {
        Ok(format!("`{name}`"))
    }
}

fn fields_at(q: &Query<'_>, at: usize) -> Option<Bindings> {
    binding::pipeline_fields_at(q, at, unquote)
}

pub struct LogsInsightsService;

impl LogsInsightsService {
    /// What Logs Insights would refuse in a query that parses: an
    /// aggregation outside `stats`, calls with the wrong number of
    /// arguments, and log groups the catalog cache does not have.
    fn problems(&self, q: &Query<'_>) -> Vec<Problem> {
        let mut out = Vec::new();
        let groups = support::complete(q.catalog, &[]).filter(|g| g.len() < LISTING_CAP);
        let connection = q.context.connection_name().unwrap_or("this connection");
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            let start = statement.range.start;
            let tree = &statement.tree;
            for call in tree.nodes(start).into_iter().filter(|n| n.item.kind == CALL) {
                let Some(name) = call.item.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION) else {
                    continue;
                };
                let name = name.item.text.to_string();
                let range = call.start..call.start + call.item.len();
                let command = support::ancestors_at(tree, call.start - start)
                    .iter()
                    .find(|a| a.item.kind == CLAUSE)
                    .and_then(|c| complete::command_name(c.item));
                if docs::is_aggregation(&name) && command.as_deref() != Some("stats") {
                    out.push(problem(
                        range.clone(),
                        format!("{} is an aggregation: it belongs in stats", code(&name)),
                        support::REFUSED,
                    ));
                }
                if let Some(message) = arity(call.item, &name) {
                    out.push(problem(range, message, support::ARITY));
                }
            }
            if let Some(groups) = &groups {
                for line in header::headers(statement, true, false) {
                    if line.kind != Kind::LogGroups {
                        continue;
                    }
                    for (name, range) in group_names(q.text(), &line.range) {
                        if groups.iter().any(|g| g.kind == NodeKind::Table && g.name == name) {
                            continue;
                        }
                        let suggestion =
                            support::closest(name, groups.iter().map(|g| g.name.as_str())).map(str::to_string);
                        out.push(Problem::new(Unknown {
                            range,
                            message: format!("no log group {} in the catalog cache of `{connection}`", code(name)),
                            severity: Severity::Warning,
                            suggestion,
                            code: support::UNKNOWN_NAME,
                        }));
                    }
                }
            }
        }
        out
    }
}

/// An error that `code` says the kind of.
fn problem(range: Range<usize>, message: String, code: &'static str) -> Problem {
    Problem::new(Unknown {
        range,
        message,
        severity: Severity::Error,
        suggestion: None,
        code,
    })
}

/// The message for a call given too few or too many arguments.
fn arity(call: &Node, name: &str) -> Option<String> {
    let doc = docs::function(name)?;
    let args = call.children().iter().find_map(|c| match c {
        Element::Node(n) if n.kind == ARGS => Some(n),
        _ => None,
    })?;
    let given = support::arguments(args, 0, &args.text()).len();
    let (min, max) = (doc.min_args(), doc.max_args());
    // `count(*)` is `count` with its optional argument.
    if given >= min && max.is_none_or(|max| given <= max) {
        return None;
    }
    Some(support::arity_message(&code(doc.name), min, max, given))
}

/// The names on a `-- log groups:` line, each with where it stands.
fn group_names<'t>(text: &'t str, line: &Range<usize>) -> Vec<(&'t str, Range<usize>)> {
    let content = &text[line.clone()];
    let Some(colon) = content.find(':') else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut at = line.start + colon + 1;
    for part in content[colon + 1..].split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            let offset = at + part.find(trimmed).unwrap_or(0);
            out.push((trimmed, offset..offset + trimmed.len()));
        }
        at += part.len() + 1;
    }
    out
}

impl LanguageService for LogsInsightsService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
            .union(Features::DEFINITION)
            .union(Features::REFERENCES)
            .union(Features::HIGHLIGHT)
            .union(Features::RENAME)
            .union(Features::FORMATTING)
            .union(Features::RANGE_FORMATTING)
            .union(Features::INLAY_HINTS)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parser::parse(text)
    }

    fn kinds(&self) -> &'static KindTable {
        &LOGS_INSIGHTS_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        complete::complete(q, at)
    }

    fn completion_documentation(&self, q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(command) = docs::command(label) {
            return Some(command.syntax_card("logsinsights"));
        }
        if let Some(function) = docs::function(label) {
            return Some(function.card("logsinsights"));
        }
        if let Some(field) = docs::BUILT_IN_FIELDS.iter().find(|d| d.name == label) {
            return Some(format!("**{}**\n\n{}", field.name, field.summary));
        }
        support::cached(q.catalog, &[])
            .and_then(|groups| groups.iter().find(|g| g.name == label).cloned())
            .map(|group| group_card(q, &group.name))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        if let Some(line) = header::header_at(q, at, true, false) {
            let markdown = match line.kind {
                Kind::Range => header::describe_range(&q.text()[line.range.clone()]),
                Kind::LogGroups => {
                    let names = group_names(q.text(), &line.range);
                    match names.iter().find(|(_, range)| range.start <= at && at <= range.end) {
                        Some((name, range)) => {
                            return Some(Hover {
                                markdown: group_card(q, name),
                                range: Some(range.clone()),
                            });
                        }
                        None => format!(
                            "**gridpnt** reads this line: the query reads the log groups it names ({}). The server never sees it.",
                            names.len()
                        ),
                    }
                }
            };
            return Some(Hover {
                markdown,
                range: Some(line.range),
            });
        }
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let token = word_at(tree, rel)?;
        let start = statement.range.start;
        let range = Some(start + token.start..start + token.start + token.item.len());
        let text: &str = &token.item.text;
        let markdown = match token.item.kind {
            KEYWORD => {
                let first_in_command = support::ancestors_at(tree, token.start)
                    .iter()
                    .find(|a| a.item.kind == CLAUSE)
                    .and_then(|c| c.item.tokens(c.start).into_iter().find(|t| t.item.kind == KEYWORD))
                    .is_some_and(|t| t.start == token.start);
                if first_in_command {
                    docs::command(text)?.syntax_card("logsinsights")
                } else {
                    shared_docs::find(docs::WORDS, text, true)?.syntax_card("logsinsights")
                }
            }
            FUNCTION => docs::function(text)?.card("logsinsights"),
            FIELD | VARIABLE | SyntaxKind::QUOTED_NAME => field_card(q, tree, start, &token),
            DURATION => format!("{text}: {}", promql::lexer::describe_duration(text)?),
            _ => return None,
        };
        Some(Hover { markdown, range })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let cover = tree.covering(rel.min(tree.len()), Bias::Left)?;
        let mut ancestors = cover.ancestors().peekable();
        while let Some(ancestor) = ancestors.next() {
            if ancestor.item.kind != ARGS {
                continue;
            }
            let end = ancestor.start + ancestor.item.len();
            let closed = ancestor
                .item
                .children()
                .last()
                .is_some_and(|c| c.kind() == crate::lsp::text::kinds::R_PAREN);
            if !(rel > ancestor.start && (rel < end || !closed)) {
                continue;
            }
            let call = ancestors.peek().filter(|a| a.item.kind == CALL)?;
            let name = call.item.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION)?;
            let doc = docs::function(&name.item.text)?;
            let mut offset = ancestor.start;
            let mut argument = 0;
            for child in ancestor.item.children() {
                if offset >= rel {
                    break;
                }
                if child.kind() == COMMA {
                    argument += 1;
                }
                offset += child.len();
            }
            return Some(shared_docs::signature_help(doc, argument));
        }
        None
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.definition(at))
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.references(at, include_declaration))
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.highlights(at))
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        let bindings = fields_at(q, at)?;
        let occurrence = bindings.at(at)?;
        bindings.defines(occurrence.symbol).then(|| occurrence.range.clone())
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        match fields_at(q, at) {
            Some(bindings) => binding::rename_pipeline_field(&bindings, at, new_name, spell),
            None => Ok(Vec::new()),
        }
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        self.problems(q).iter().flat_map(|p| p.fixes(&range)).collect()
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        printer::format_document(q, range, &format::InsightsStyle)
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            if statement.range.end < range.start || statement.range.start > range.end {
                continue;
            }
            out.extend(support::parameter_hints(
                &statement.tree,
                statement.range.start,
                q.text(),
                &range,
                docs::function,
            ));
        }
        out
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = support::syntax_diagnostics(q);
        out.extend(self.problems(q).iter().map(|p| p.unknown.diagnostic()));
        out
    }

    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        support::outline_with_bound_names(q, &LOGS_INSIGHTS_KINDS, "field named by the query", unquote)
    }
}

fn word_at(tree: &Node, at: usize) -> Option<At<'_, Token>> {
    let wanted = |kind: SyntaxKind| complete::is_word(kind) || matches!(kind, DURATION | SyntaxKind::QUOTED_NAME);
    [Bias::Right, Bias::Left]
        .into_iter()
        .filter_map(|bias| tree.covering(at.min(tree.len()), bias))
        .map(|cover| cover.token)
        .find(|t| wanted(t.item.kind))
}

/// A log group's card: its class and size, and the fields found in it.
fn group_card(q: &Query<'_>, name: &str) -> String {
    let mut md = format!("log group `{name}`");
    if let Some(group) = support::cached(q.catalog, &[]).and_then(|g| g.iter().find(|g| g.name == name).cloned())
        && !group.detail.is_empty()
    {
        md.push_str(&format!(": {}", group.detail));
    }
    if let Some(fields) = support::cached(q.catalog, &[name]) {
        let shown: Vec<String> = fields.iter().take(20).map(|f| format!("`{}`", f.name)).collect();
        if !shown.is_empty() {
            md.push_str(&format!("\n\nFields seen in recent events: {}", shown.join(", ")));
        }
    }
    md
}

/// A field's card: a built-in field's meaning, what the cache found of a
/// log group's field, or the command that names one of the query's own.
fn field_card(q: &Query<'_>, tree: &Node, start: usize, token: &At<'_, Token>) -> String {
    let name = unquote(&token.item.text);
    if let Some(field) = docs::BUILT_IN_FIELDS.iter().find(|d| d.name == name) {
        return format!("**{}**\n\n{}", field.name, field.summary);
    }
    let bindings = binding::pipeline_fields(tree, start, unquote);
    let at = start + token.start;
    if bindings.at(at).is_some_and(|o| bindings.defines(o.symbol)) {
        let command = bindings.definition(at).into_iter().next().and_then(|d| {
            support::ancestors_at(tree, d.start - start)
                .iter()
                .find(|a| a.item.kind == CLAUSE)
                .and_then(|c| complete::command_name(c.item))
        });
        return match command {
            Some(command) => format!("field {}, named by `{command}` in this query", code(&name)),
            None => format!("field {}, named by this query", code(&name)),
        };
    }
    let mut md = format!("field {}", code(&name));
    for (path, nodes) in q.catalog.listings() {
        if let [group] = path.as_slice()
            && let Some(field) = nodes.iter().find(|n| n.kind == NodeKind::Column && n.name == name)
        {
            md.push_str(&format!("\n\n- in `{group}`: {}", field.detail));
        }
    }
    md
}
