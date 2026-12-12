//! The worker side of the server: each request is answered here, on a
//! worker thread, from a snapshot of its document taken when it arrived.
//! The document's language service answers; this module turns its byte
//! offsets into LSP positions and its results into LSP's JSON.

use std::collections::HashMap;
use std::io::Write;
use std::ops::Range;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};

use super::analysis::{self, Analysis};
use super::catalog::View;
use super::context::{Choice, Context};
use super::document::Document;
use super::features::{self, FoldKind};
use super::position::Encoding;
use super::publish::publish;
use super::rpc::{self, Outbox};
use super::service::{self, Cancel, LanguageService, Query};
use super::uri::{catalog_path, catalog_uri};
use super::{Captured, Job, MAX_SYMBOLS, Shared, capture, commands, dialect, lock, new_entry, position, write};

/// Answer requests from `inbox` until it closes.
pub(super) fn work<W: Write>(
    shared: &Shared,
    inbox: &Mutex<Receiver<Job>>,
    outbox: &Outbox<W>,
    in_flight: &Mutex<HashMap<String, Cancel>>,
) {
    loop {
        let job = match lock(inbox).recv() {
            Ok(job) => job,
            Err(_) => return,
        };
        let cancelled = || Failure::from((rpc::REQUEST_CANCELLED, "request cancelled".to_string()));
        let answer = if job.cancel.is_cancelled() {
            Err(cancelled())
        } else {
            let snapshot = job.document.clone().map(|captured| Snapshot::of(shared, captured));
            let answer = answer(shared, outbox, &job.method, &job.params, &job.cancel, snapshot);
            if job.cancel.is_cancelled() {
                Err(cancelled())
            } else {
                answer
            }
        };
        lock(in_flight).remove(&job.id.to_string());
        let message = match answer {
            Ok(result) => rpc::ok(job.id, result),
            Err(Failure {
                code,
                message,
                data: None,
            }) => rpc::error(job.id, code, &message),
            Err(Failure {
                code,
                message,
                data: Some(data),
            }) => rpc::error_with_data(job.id, code, &message, data),
        };
        outbox.answer(job.sequence, message);
    }
}

type Answer = Result<Json, Failure>;

/// Why a request failed, as JSON-RPC's error object says it.
struct Failure {
    code: i64,
    message: String,
    /// What an editor plugin can act on, such as `gridpnt.send` finding no
    /// gridpnt running.
    data: Option<Json>,
}

impl From<(i64, String)> for Failure {
    fn from((code, message): (i64, String)) -> Self {
        Failure {
            code,
            message,
            data: None,
        }
    }
}

/// One open document as a request sees it.
pub(super) struct Snapshot {
    pub(super) document: Arc<Document>,
    pub(super) context: Arc<Context>,
    pub(super) analysis: Arc<Analysis>,
    view: View,
    encoding: Encoding,
}

impl Snapshot {
    /// The document as it stands now.
    pub(super) fn take(shared: &Shared, uri: &str) -> Option<Snapshot> {
        capture(shared, uri).map(|captured| Snapshot::of(shared, captured))
    }

    fn of(shared: &Shared, captured: Captured) -> Snapshot {
        let Captured {
            document,
            entry,
            encoding,
        } = captured;
        let analysis = Arc::clone(entry.analysis.get_or_init(|| {
            Arc::new(analysis::analyze(
                &document.text,
                &entry.context,
                entry.previous.as_deref(),
            ))
        }));
        let view = shared.catalogs.view_for(&entry.context);
        Snapshot {
            document,
            context: entry.context,
            analysis,
            view,
            encoding,
        }
    }

    pub(super) fn query<'a>(&'a self, cancel: &'a Cancel) -> Query<'a> {
        Query {
            document: &self.document,
            analysis: &self.analysis,
            context: &self.context,
            catalog: &self.view,
            cancel,
        }
    }

    pub(super) fn service(&self) -> &'static dyn LanguageService {
        service::for_dialect(self.context.dialect)
    }

    fn offset(&self, value: Option<&Json>) -> Option<usize> {
        Some(self.document.offset(position(value?)?, self.encoding))
    }

    fn position(&self, offset: usize) -> Json {
        let p = self.document.position(offset, self.encoding);
        json!({ "line": p.line, "character": p.character })
    }

    pub(super) fn range(&self, range: &Range<usize>) -> Json {
        json!({ "start": self.position(range.start), "end": self.position(range.end) })
    }

    fn byte_range(&self, value: Option<&Json>) -> Option<Range<usize>> {
        let value = value?;
        let start = self.offset(value.get("start"))?;
        let end = self.offset(value.get("end"))?;
        Some(start..end.max(start))
    }

    fn edits(&self, edits: &[service::Edit]) -> Json {
        Json::Array(
            edits
                .iter()
                .map(|edit| json!({ "range": self.range(&edit.range), "newText": edit.new_text }))
                .collect(),
        )
    }
}

fn answer<W: Write>(
    shared: &Shared,
    outbox: &Outbox<W>,
    method: &str,
    params: &Json,
    cancel: &Cancel,
    snapshot: Option<Snapshot>,
) -> Answer {
    match method {
        "workspace/symbol" => return Ok(workspace_symbols(shared, params, cancel)),
        "workspace/executeCommand" => return execute(shared, outbox, params, snapshot),
        "completionItem/resolve" => return Ok(resolve_completion(params, cancel, snapshot)),
        "codeLens/resolve" => return Ok(resolve_lens(params)),
        _ => {}
    }
    let Some(snapshot) = snapshot else {
        return Ok(empty_result(method));
    };
    let q = snapshot.query(cancel);
    let service = snapshot.service();
    let at = || snapshot.offset(params.get("position"));
    let result = match method {
        "textDocument/completion" => {
            let Some(at) = at() else {
                return Ok(empty_result(method));
            };
            let list = service.completion(&q, at);
            let replaced = service.completion_range(&q, at).map(|range| snapshot.range(&range));
            let uri = snapshot.document.uri.clone();
            let snippets = super::read(&shared.state).snippets;
            let items: Vec<Json> = list
                .items
                .into_iter()
                .map(|item| {
                    let mut json = json!({
                        "label": item.label,
                        "kind": item.kind as u8,
                        "detail": item.detail,
                        "sortText": format!("{}{}", item.rank, item.label.to_lowercase()),
                        "data": { "uri": uri },
                    });
                    if let Some(filter) = item.filter_text {
                        json["filterText"] = json!(filter);
                    }
                    let snippet = item.snippet.filter(|_| snippets);
                    // A text edit replaces the range given; it carries the
                    // snippet when there is one, as LSP reads `newText` in
                    // the item's text format.
                    if let Some(range) = &replaced {
                        let new_text = snippet.clone().map_or_else(|| json["label"].clone(), Json::from);
                        json["textEdit"] = json!({ "range": range, "newText": new_text });
                    }
                    if let Some(snippet) = snippet {
                        json["insertText"] = json!(snippet);
                        json["insertTextFormat"] = json!(2);
                    }
                    json
                })
                .collect();
            json!({ "isIncomplete": list.incomplete, "items": items })
        }
        "textDocument/hover" => {
            let Some(at) = at() else { return Ok(Json::Null) };
            if let Some(card) = context_card(&snapshot.context, at) {
                return Ok(json!({ "contents": { "kind": "markdown", "value": card } }));
            }
            match service.hover(&q, at) {
                Some(hover) => {
                    let mut json = json!({ "contents": { "kind": "markdown", "value": hover.markdown } });
                    if let Some(range) = hover.range {
                        json["range"] = snapshot.range(&range);
                    }
                    json
                }
                None => Json::Null,
            }
        }
        "textDocument/signatureHelp" => {
            let Some(at) = at() else { return Ok(Json::Null) };
            let offsets = super::read(&shared.state).label_offsets.then_some(snapshot.encoding);
            match service.signature_help(&q, at) {
                Some(help) => json!({
                    "signatures": help.signatures.iter().map(|s| json!({
                        "label": s.label,
                        "documentation": s.documentation,
                        "parameters": parameter_labels(&s.label, &s.parameters, offsets),
                    })).collect::<Vec<_>>(),
                    "activeSignature": help.active_signature,
                    "activeParameter": help.active_parameter,
                }),
                None => Json::Null,
            }
        }
        "textDocument/definition" | "textDocument/references" => {
            let Some(at) = at() else { return Ok(json!([])) };
            let ranges = if method == "textDocument/definition" {
                service.definition(&q, at)
            } else {
                let declaration = params
                    .pointer("/context/includeDeclaration")
                    .and_then(Json::as_bool)
                    .unwrap_or(true);
                service.references(&q, at, declaration)
            };
            let uri = &snapshot.document.uri;
            Json::Array(
                ranges
                    .iter()
                    .map(|r| json!({ "uri": uri, "range": snapshot.range(r) }))
                    .collect(),
            )
        }
        "textDocument/documentHighlight" => {
            let Some(at) = at() else { return Ok(json!([])) };
            Json::Array(
                service
                    .highlights(&q, at)
                    .iter()
                    .map(|h| json!({ "range": snapshot.range(&h.range), "kind": if h.write { 3 } else { 2 } }))
                    .collect(),
            )
        }
        "textDocument/prepareRename" => {
            let Some(at) = at() else { return Ok(Json::Null) };
            match service.prepare_rename(&q, at) {
                Some(range) => json!({
                    "range": snapshot.range(&range),
                    "placeholder": &snapshot.document.text[range.clone()],
                }),
                None => Json::Null,
            }
        }
        "textDocument/rename" => {
            let Some(at) = at() else { return Ok(Json::Null) };
            let new_name = params.get("newName").and_then(Json::as_str).unwrap_or("");
            match service.rename(&q, at, new_name) {
                Ok(edits) if edits.is_empty() => Json::Null,
                Ok(edits) => json!({ "changes": { snapshot.document.uri.clone(): snapshot.edits(&edits) } }),
                Err(reason) => return Err((rpc::REQUEST_FAILED, reason).into()),
            }
        }
        "textDocument/codeAction" => code_actions(&snapshot, &q, params),
        "textDocument/formatting" => snapshot.edits(&service.format(&q, None)),
        "textDocument/rangeFormatting" => match snapshot.byte_range(params.get("range")) {
            Some(range) => snapshot.edits(&service.format(&q, Some(range))),
            None => json!([]),
        },
        "textDocument/documentSymbol" => {
            Json::Array(service.symbols(&q).iter().map(|s| symbol_json(&snapshot, s)).collect())
        }
        "textDocument/codeLens" => lenses(&snapshot),
        "textDocument/semanticTokens/full" => semantic_tokens(&snapshot, service, &q, None),
        "textDocument/semanticTokens/range" => {
            let range = snapshot.byte_range(params.get("range"));
            semantic_tokens(&snapshot, service, &q, range)
        }
        "textDocument/foldingRange" => folding(&snapshot, service, &q),
        "textDocument/selectionRange" => selection_ranges(&snapshot, service, &q, params),
        "textDocument/inlayHint" => {
            let range = snapshot
                .byte_range(params.get("range"))
                .unwrap_or(0..snapshot.document.text.len());
            Json::Array(
                service
                    .inlay_hints(&q, range)
                    .iter()
                    .map(|h| json!({ "position": snapshot.position(h.offset), "label": h.label }))
                    .collect(),
            )
        }
        _ => empty_result(method),
    };
    Ok(result)
}

/// A signature's parameters as LSP's `ParameterInformation`. Where the
/// editor takes them (`encoding` is the session's units then), each label
/// is sent as where the parameter stands in the signature's label, start
/// and end, rather than as its text, which the editor would look for
/// itself and could find inside another parameter: `date` in
/// `DATEADD(datepart, number, date)`. Each is looked for after the one
/// before, a whole word where it can be; one not found is sent as text.
fn parameter_labels(label: &str, parameters: &[String], encoding: Option<Encoding>) -> Vec<Json> {
    let Some(encoding) = encoding else {
        return parameters.iter().map(|p| json!({ "label": p })).collect();
    };
    let mut from = label.find('(').map_or(0, |open| open + 1);
    parameters
        .iter()
        .map(|parameter| match find_parameter(label, parameter, from) {
            Some(start) => {
                let end = start + parameter.len();
                from = end;
                let units = |at: usize| encoding.units(&label[..at]);
                json!({ "label": [units(start), units(end)] })
            }
            None => json!({ "label": parameter }),
        })
        .collect()
}

/// Where `parameter` first stands in `label` at or after `from`: as a whole
/// word when it stands so anywhere, otherwise wherever it does.
fn find_parameter(label: &str, parameter: &str, from: usize) -> Option<usize> {
    if parameter.is_empty() {
        return None;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let starts: Vec<usize> = label
        .get(from..)?
        .match_indices(parameter)
        .map(|(at, _)| from + at)
        .collect();
    let whole = starts.iter().copied().find(|&start| {
        let before = label[..start].chars().next_back();
        let after = label[start + parameter.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    });
    whole.or_else(|| starts.first().copied())
}

/// What the directive line comes to, shown when it is hovered, so the
/// context a document resolved to can be checked. (EDIT-006)
fn context_card(context: &Context, at: usize) -> Option<String> {
    if !context.directive.as_ref()?.contains(&at) {
        return None;
    }
    let connection = match &context.connection {
        Some(c) if c.write => format!("connection `{}` ({}, writes on)", c.name, c.dialect.name),
        Some(c) => format!("connection `{}` ({}, read-only)", c.name, c.dialect.name),
        None => "no connection".to_string(),
    };
    Some(format!(
        "**gridpnt**: {} (`{}`), {connection}; chosen by {}",
        context.dialect.name, context.dialect.id, context.chosen_by
    ))
}

/// What a request answers when there is nothing to say, such as for a
/// document that is not open.
fn empty_result(method: &str) -> Json {
    match method {
        "textDocument/completion" => json!({ "isIncomplete": false, "items": [] }),
        "textDocument/hover" | "textDocument/signatureHelp" | "textDocument/prepareRename" | "textDocument/rename" => {
            Json::Null
        }
        "textDocument/semanticTokens/full" | "textDocument/semanticTokens/range" => json!({ "data": [] }),
        _ => json!([]),
    }
}

fn symbol_json(snapshot: &Snapshot, symbol: &features::Symbol) -> Json {
    json!({
        "name": symbol.name,
        "detail": symbol.detail,
        "kind": symbol.kind as u8,
        "range": snapshot.range(&symbol.range),
        "selectionRange": snapshot.range(&symbol.selection),
        "children": symbol.children.iter().map(|c| symbol_json(snapshot, c)).collect::<Vec<_>>(),
    })
}

fn code_actions(snapshot: &Snapshot, q: &Query<'_>, params: &Json) -> Json {
    let range = snapshot.byte_range(params.get("range")).unwrap_or(0..0);
    let uri = &snapshot.document.uri;
    let statement = snapshot.analysis.statement_at(&snapshot.document.text, range.start);
    let mut actions = snapshot.service().code_actions(q, range);
    actions.extend(commands::dialect_actions(
        uri,
        &snapshot.document.text,
        &snapshot.context,
        statement,
    ));
    Json::Array(
        actions
            .into_iter()
            .map(|action| {
                let mut json = json!({ "title": action.title, "kind": action.kind });
                if !action.edits.is_empty() {
                    json["edit"] = json!({ "changes": { uri.clone(): snapshot.edits(&action.edits) } });
                }
                if let Some(command) = action.command {
                    json["command"] = json!({
                        "title": command.title,
                        "command": command.command,
                        "arguments": command.arguments,
                    });
                }
                json
            })
            .collect(),
    )
}

/// A Run lens above each statement.
fn lenses(snapshot: &Snapshot) -> Json {
    let title = commands::lens_title(&snapshot.context);
    Json::Array(
        snapshot
            .analysis
            .statements
            .iter()
            .map(|statement| {
                let start = snapshot.position(statement.range.start);
                let arguments = json!([snapshot.document.uri, start]);
                json!({
                    "range": { "start": start, "end": start },
                    "command": { "title": title, "command": commands::SEND, "arguments": arguments },
                    "data": { "title": title, "arguments": arguments },
                })
            })
            .collect(),
    )
}

fn resolve_lens(params: &Json) -> Json {
    let mut lens = params.clone();
    if lens.get("command").is_none()
        && let Some(data) = params.get("data")
    {
        lens["command"] = json!({
            "title": data.get("title").cloned().unwrap_or(json!("▶ Run")),
            "command": commands::SEND,
            "arguments": data.get("arguments").cloned().unwrap_or(json!([])),
        });
    }
    lens
}

fn resolve_completion(params: &Json, cancel: &Cancel, snapshot: Option<Snapshot>) -> Json {
    let mut item = params.clone();
    let label = params.get("label").and_then(Json::as_str).unwrap_or("");
    if let Some(snapshot) = snapshot
        && let Some(docs) = snapshot
            .service()
            .completion_documentation(&snapshot.query(cancel), label)
    {
        item["documentation"] = json!({ "kind": "markdown", "value": docs });
    }
    item
}

/// Semantic tokens, relative-encoded as LSP asks, split at line breaks.
fn semantic_tokens(
    snapshot: &Snapshot,
    service: &dyn LanguageService,
    q: &Query<'_>,
    range: Option<Range<usize>>,
) -> Json {
    let text = &snapshot.document.text;
    let mut data = Vec::new();
    let (mut last_line, mut last_start) = (0u32, 0u32);
    for token in service.semantic_tokens(q, range) {
        // One token per line: not every editor takes tokens that span lines.
        let mut start = token.range.start;
        for piece in text[token.range.clone()].split_inclusive('\n') {
            let body = piece.trim_end_matches(['\n', '\r']);
            if !body.is_empty() {
                let from = snapshot.document.position(start, snapshot.encoding);
                let to = snapshot.document.position(start + body.len(), snapshot.encoding);
                let delta_line = from.line - last_line;
                let delta_start = if delta_line == 0 {
                    from.character - last_start
                } else {
                    from.character
                };
                data.extend([
                    delta_line,
                    delta_start,
                    to.character - from.character,
                    token.token_type.index(),
                    0,
                ]);
                (last_line, last_start) = (from.line, from.character);
            }
            start += piece.len();
        }
    }
    json!({ "data": data })
}

fn folding(snapshot: &Snapshot, service: &dyn LanguageService, q: &Query<'_>) -> Json {
    let lines = &snapshot.document.lines;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for fold in service.folding(q) {
        let start = lines.line_of(fold.range.start);
        let end = lines.line_of(fold.range.end.saturating_sub(1).max(fold.range.start));
        if end <= start || !seen.insert((start, end)) {
            continue;
        }
        let mut json = json!({ "startLine": start, "endLine": end });
        if fold.kind == FoldKind::Comment {
            json["kind"] = json!("comment");
        }
        out.push(json);
    }
    Json::Array(out)
}

fn selection_ranges(snapshot: &Snapshot, service: &dyn LanguageService, q: &Query<'_>, params: &Json) -> Json {
    let positions = params
        .get("positions")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    Json::Array(
        positions
            .iter()
            .map(|p| {
                let at = snapshot.offset(Some(p)).unwrap_or(0);
                let ranges = service.selection(q, at);
                let mut nested = Json::Null;
                for range in ranges.iter().rev() {
                    let mut entry = json!({ "range": snapshot.range(range) });
                    if !nested.is_null() {
                        entry["parent"] = nested;
                    }
                    nested = entry;
                }
                if nested.is_null() {
                    nested = json!({ "range": { "start": p, "end": p } });
                }
                nested
            })
            .collect(),
    )
}

/// Tables, views and columns matching the query, across the cached
/// catalogs of every connection. (EDIT-010)
fn workspace_symbols(shared: &Shared, params: &Json, cancel: &Cancel) -> Json {
    let query = params.get("query").and_then(Json::as_str).unwrap_or("");
    let mut hits = Vec::new();
    for source in shared.catalogs.all_sources() {
        if cancel.is_cancelled() {
            break;
        }
        let (found, _) = source.view().search_symbols(query, MAX_SYMBOLS);
        hits.extend(found.into_iter().map(|hit| (source.name().to_string(), hit)));
    }
    hits.sort_by(|a, b| a.1.rank.cmp(&b.1.rank).then_with(|| a.1.path.cmp(&b.1.path)));
    hits.truncate(MAX_SYMBOLS);
    Json::Array(
        hits.into_iter()
            .map(|(connection, hit)| {
                let (_, parent) = hit.path.split_last().unwrap_or((&hit.node.name, &[]));
                let container = if parent.is_empty() {
                    connection.clone()
                } else {
                    format!("{connection}: {}", parent.join("."))
                };
                json!({
                    "name": hit.node.name,
                    "kind": symbol_kind(hit.node.kind) as u8,
                    "containerName": container,
                    "location": {
                        "uri": catalog_uri(&connection, &hit.path),
                        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } }
                    }
                })
            })
            .collect(),
    )
}

fn symbol_kind(kind: crate::backend::NodeKind) -> features::SymbolKind {
    use crate::backend::NodeKind;
    match kind {
        NodeKind::Catalog => features::SymbolKind::Namespace,
        NodeKind::Schema => features::SymbolKind::Module,
        NodeKind::Table => features::SymbolKind::Class,
        NodeKind::View => features::SymbolKind::Interface,
        NodeKind::Column => features::SymbolKind::Field,
    }
}

fn execute<W: Write>(shared: &Shared, outbox: &Outbox<W>, params: &Json, snapshot: Option<Snapshot>) -> Answer {
    let command = params.get("command").and_then(Json::as_str).unwrap_or("");
    let arguments = params
        .get("arguments")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let uri = arguments.first().and_then(Json::as_str).unwrap_or("").to_string();
    let invalid = |message: String| Err(Failure::from((rpc::INVALID_PARAMS, message)));
    let failed = |message: &str| Err(Failure::from((rpc::REQUEST_FAILED, message.to_string())));
    match command {
        commands::USE_CONNECTION => {
            let mut names: Vec<String> = shared.catalogs.infos().into_iter().map(|c| c.name).collect();
            if let Some((launch, _)) = &shared.catalogs.launch
                && !names.contains(&launch.name)
                && !launch.name.is_empty()
            {
                names.push(launch.name.clone());
            }
            let Some(name) = arguments.get(1).and_then(Json::as_str) else {
                let current = snapshot
                    .as_ref()
                    .and_then(|s| s.context.connection_name().map(str::to_string));
                return Ok(json!({ "connections": names, "current": current }));
            };
            if !names.iter().any(|n| n == name) {
                return invalid(format!("no connection is called `{name}`; known: {}", names.join(", ")));
            }
            // A connection chosen by hand may open to fetch what its cache
            // lacks; one named only in a file's directive may not.
            if let (Some(source), Some(opener)) = (shared.catalogs.source(name), &shared.catalogs.opener) {
                source.allow_opening(Arc::clone(opener));
            }
            let directive = choose(shared, outbox, &uri, |choice| {
                choice.connection = Some(name.to_string());
            });
            Ok(json!({ "directive": directive }))
        }
        commands::USE_DIALECT => {
            let Some(name) = arguments.get(1).and_then(Json::as_str) else {
                let current = snapshot.as_ref().map(|s| s.context.dialect.id);
                return Ok(json!({ "dialects": commands::dialect_names(), "current": current }));
            };
            let Some(dialect) = dialect::by_name(name) else {
                return invalid(format!("no dialect is called `{name}`"));
            };
            let directive = choose(shared, outbox, &uri, |choice| choice.dialect = Some(dialect));
            Ok(json!({ "directive": directive }))
        }
        commands::SEND => {
            let Some(snapshot) = snapshot else {
                return invalid(format!("{uri} is not open"));
            };
            let text = &snapshot.document.text;
            let argument = arguments.get(1);
            // A range runs what it covers, as a selection in the editor
            // does; a position runs the statement there.
            let statement = match argument.filter(|value| value.get("start").is_some()) {
                Some(range) => {
                    let Some(range) = snapshot.byte_range(Some(range)) else {
                        return invalid("the range has no valid start and end".into());
                    };
                    match commands::selection(text, range, snapshot.context.body_start) {
                        Some(selected) => selected.to_string(),
                        None => return failed("there is nothing to run in the selection"),
                    }
                }
                None => {
                    let at = snapshot.offset(argument).unwrap_or(snapshot.context.body_start);
                    match snapshot.analysis.statement_at(text, at) {
                        Some(statement) => statement.text.to_string(),
                        None => return failed("there is no statement here to run"),
                    }
                }
            };
            // Both answers name the connection the statement was for, so a
            // plugin can show that gridpnt, or, when `data` says none was
            // running, offer to open one.
            let connection = snapshot.context.connection_name();
            match commands::send(&statement, connection, shared.run_dir.as_deref()) {
                Ok(()) => Ok(json!({ "sent": true, "connection": connection })),
                Err(not_sent) => Err(Failure {
                    code: rpc::REQUEST_FAILED,
                    message: not_sent.reason,
                    data: Some(json!({ "running": !not_sent.nothing_running, "connection": connection })),
                }),
            }
        }
        commands::DESCRIBE => {
            let Some((connection, path)) = catalog_path(&uri) else {
                return invalid(format!("`{uri}` is not a gridpnt://catalog/ URI"));
            };
            let Some(source) = shared.catalogs.source(&connection) else {
                return invalid(format!("no connection is called `{connection}`"));
            };
            match commands::describe(&source.view(), &connection, source.dialect(), &path) {
                Some(found) => Ok(json!({
                    "connection": connection,
                    "name": found.name,
                    "markdown": found.markdown,
                })),
                None => invalid(format!("`{uri}` names a connection but no object in it")),
            }
        }
        // `run` is kept for executing (IFACE-008); the old name says what
        // replaced it.
        "gridpnt.run" => invalid("`gridpnt.run` is now `gridpnt.send`".into()),
        other => invalid(format!("unknown command `{other}`")),
    }
}

/// Record a choice for a document and check it again under its new
/// context. Answers the edit, as LSP's `TextEdit`, that writes the
/// document's choices into its directive, or null when it is not open.
fn choose<W: Write>(shared: &Shared, outbox: &Outbox<W>, uri: &str, update: impl FnOnce(&mut Choice)) -> Json {
    let mut state = write(&shared.state);
    let choice = state.choices.entry(uri.to_string()).or_default();
    update(choice);
    let choice = choice.clone();
    let mut directive = Json::Null;
    if let Some(document) = state.documents.get(uri) {
        let entry = new_entry(shared, &state, &document, None);
        if let Some(edit) = commands::directive_edit(&document.text, &choice, &entry.context) {
            let at = |offset: usize| {
                let p = document.position(offset, state.encoding);
                json!({ "line": p.line, "character": p.character })
            };
            directive = json!({
                "range": { "start": at(edit.range.start), "end": at(edit.range.end) },
                "newText": edit.new_text,
            });
        }
        state.entries.insert(uri.to_string(), entry);
    }
    drop(state);
    publish(shared, uri, outbox);
    directive
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offsets(label: &str, parameters: &[&str], encoding: Encoding) -> Vec<Json> {
        let parameters: Vec<String> = parameters.iter().map(|p| p.to_string()).collect();
        parameter_labels(label, &parameters, Some(encoding))
            .into_iter()
            .map(|p| p["label"].clone())
            .collect()
    }

    #[test]
    fn a_parameter_is_where_it_stands_not_where_its_text_first_appears() {
        // `date` also stands inside `datepart`, and in the function's name.
        let label = "DATEADD(datepart, number, date) → datetime";
        assert_eq!(
            offsets(label, &["datepart", "number", "date"], Encoding::Utf16),
            [json!([8, 16]), json!([18, 24]), json!([26, 30])]
        );
        // Without brackets (a command), and in brackets of its own.
        assert_eq!(offsets("HGETALL key", &["key"], Encoding::Utf8), [json!([8, 11])]);
        assert_eq!(
            offsets(
                "substring(original, start, [length])",
                &["original", "start", "length"],
                Encoding::Utf8
            ),
            [json!([10, 18]), json!([20, 25]), json!([28, 34])]
        );
        // One that is not in the label goes as its text, as all do to an
        // editor that takes no offsets.
        assert_eq!(
            offsets("f(a)", &["a", "b"], Encoding::Utf8),
            [json!([2, 3]), json!("b")]
        );
        let parameters = ["a".to_string()];
        assert_eq!(parameter_labels("f(a)", &parameters, None), [json!({ "label": "a" })]);
    }

    #[test]
    fn offsets_count_in_the_sessions_units() {
        // `é` is one UTF-16 unit and two UTF-8 bytes; `𝕏` two and four.
        let label = "f(é, 𝕏, x)";
        assert_eq!(
            offsets(label, &["é", "𝕏", "x"], Encoding::Utf16),
            [json!([2, 3]), json!([5, 7]), json!([9, 10])]
        );
        assert_eq!(
            offsets(label, &["é", "𝕏", "x"], Encoding::Utf8),
            [json!([2, 4]), json!([6, 10]), json!([12, 13])]
        );
    }
}
