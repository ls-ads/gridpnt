//! Language Server Protocol (LSP) server over stdio: completion and hover only,
//! built on gridpnt's shared catalog cache. (EDIT-003, D-009)
//!
//! Speaks standard LSP JSON-RPC 2.0 (`Content-Length` headers) on stdin/stdout.
//! Never imports a concrete database backend; works from the on-disk
//! `CatalogCache` (auto-reloading when the TUI or MCP updates it) and lazily
//! fetches missing table columns on demand through `Backend` when available.

pub mod sql;

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Write};

use serde_json::{Value as Json, json};

use self::sql::{AliasTarget, CompletionContext, Cte, HoverTarget, StatementScope};
use crate::backend::{Backend, CatalogNode, NodeKind};
use crate::cache::CatalogCache;
use crate::worker;

/// Hard cap on a single incoming LSP message body (16 MiB).
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// Most completion items returned per request, so huge schemas stay snappy.
const MAX_COMPLETIONS: usize = 200;
/// Most columns rendered inside one table hover card.
const MAX_HOVER_COLUMNS: usize = 40;

// LSP CompletionItemKind numeric values from the LSP 3.17 specification.
const KIND_FIELD: u64 = 5;
const KIND_VARIABLE: u64 = 6;
const KIND_CLASS: u64 = 7;
const KIND_INTERFACE: u64 = 8;
const KIND_MODULE: u64 = 9;

/// Catalog metadata view for one LSP session.
pub struct LspServer {
    backend: Option<Box<dyn Backend>>,
    cache: CatalogCache,
    documents: HashMap<String, String>,
    /// Paths whose lazy backend fetch failed, so we do not re-fetch on every keystroke.
    failed_paths: HashSet<Vec<String>>,
    shutdown_requested: bool,
}

impl LspServer {
    pub fn new(backend: Option<Box<dyn Backend>>, cache: CatalogCache) -> Self {
        LspServer {
            backend,
            cache,
            documents: HashMap::new(),
            failed_paths: HashSet::new(),
            shutdown_requested: false,
        }
    }

    /// Run on standard input/output. Returns the process exit code (0 when
    /// `shutdown` preceded `exit`, 1 otherwise per the LSP spec).
    pub fn run(mut self) -> io::Result<u8> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        self.serve(stdin.lock(), stdout.lock())
    }

    /// Serve LSP messages from `input` and write responses to `output`.
    pub fn serve(&mut self, mut input: impl BufRead, mut output: impl Write) -> io::Result<u8> {
        while let Some(message) = read_message(&mut input)? {
            let method = message.get("method").and_then(Json::as_str);
            if method == Some("exit") {
                return Ok(if self.shutdown_requested { 0 } else { 1 });
            }
            if let Some(reply) = self.handle(&message) {
                write_message(&mut output, &reply)?;
            }
        }
        Ok(0)
    }

    fn handle(&mut self, message: &Json) -> Option<Json> {
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Json::as_str) else {
            return id.map(|id| rpc_error(id, -32600, "invalid request: missing method"));
        };
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications carry no `id` and never receive a reply.
        let Some(id) = id else {
            match method {
                "textDocument/didOpen" => self.on_did_open(&params),
                "textDocument/didChange" => self.on_did_change(&params),
                "textDocument/didClose" => self.on_did_close(&params),
                _ => {}
            }
            return None;
        };

        match method {
            "initialize" => Some(rpc_ok(
                id,
                json!({
                    "capabilities": {
                        "textDocumentSync": 1,
                        "completionProvider": {
                            "triggerCharacters": [".", "`", "\""]
                        },
                        "hoverProvider": true
                    },
                    "serverInfo": {
                        "name": "gridpnt",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )),
            "shutdown" => {
                self.shutdown_requested = true;
                Some(rpc_ok(id, Json::Null))
            }
            "textDocument/completion" => Some(rpc_ok(id, self.on_completion(&params))),
            "textDocument/hover" => Some(rpc_ok(id, self.on_hover(&params))),
            _ => Some(rpc_error(id, -32601, &format!("method not found: {method}"))),
        }
    }

    fn on_did_open(&mut self, params: &Json) {
        let Some(doc) = params.get("textDocument") else { return };
        let (Some(uri), Some(text)) = (
            doc.get("uri").and_then(Json::as_str),
            doc.get("text").and_then(Json::as_str),
        ) else {
            return;
        };
        self.documents.insert(uri.to_string(), text.to_string());
    }

    fn on_did_change(&mut self, params: &Json) {
        let Some(uri) = params.pointer("/textDocument/uri").and_then(Json::as_str) else {
            return;
        };
        let Some(changes) = params.get("contentChanges").and_then(Json::as_array) else {
            return;
        };
        if let Some(text) = changes.last().and_then(|c| c.get("text")).and_then(Json::as_str) {
            self.documents.insert(uri.to_string(), text.to_string());
        }
    }

    fn on_did_close(&mut self, params: &Json) {
        if let Some(uri) = params.pointer("/textDocument/uri").and_then(Json::as_str) {
            self.documents.remove(uri);
        }
    }

    fn document_at(&self, params: &Json) -> Option<(&str, usize)> {
        let uri = params.pointer("/textDocument/uri").and_then(Json::as_str)?;
        let line = params.pointer("/position/line").and_then(Json::as_u64)? as u32;
        let character = params.pointer("/position/character").and_then(Json::as_u64)? as u32;
        let text = self.documents.get(uri)?.as_str();
        let offset = sql::offset_from_lsp_position(text, line, character);
        Some((text, offset))
    }

    fn on_completion(&mut self, params: &Json) -> Json {
        self.cache.reload_if_changed();
        let Some((doc, cursor)) = self.document_at(params) else {
            return json!({ "isIncomplete": false, "items": [] });
        };

        let mut raw_items: Vec<Candidate> = Vec::new();
        if !self.speaks_sql() {
            // Reading this text as SQL would guess wrong, so offer the names
            // gridpnt knows instead. (D-032)
            let prefix = word_before(doc, cursor);
            let doc = doc.to_string();
            self.complete_names(&doc, &prefix, &mut raw_items);
            return completion_list(raw_items);
        }

        let (stmt, rel_cursor) = sql::current_statement(doc, cursor);
        let scope = sql::analyse_statement(stmt);
        let context = sql::completion_context(stmt, rel_cursor);

        match context {
            CompletionContext::Qualified { chain, prefix } => {
                self.complete_qualified(&scope, &chain, &prefix, &mut raw_items);
            }
            CompletionContext::Table { prefix } => {
                self.complete_tables(&scope, &prefix, &mut raw_items);
            }
            CompletionContext::Column { prefix } => {
                self.complete_columns(&scope, &prefix, &mut raw_items);
            }
        }
        completion_list(raw_items)
    }

    fn on_hover(&mut self, params: &Json) -> Json {
        self.cache.reload_if_changed();
        let Some((doc, cursor)) = self.document_at(params) else {
            return Json::Null;
        };
        if !self.speaks_sql() {
            return Json::Null;
        }

        let (stmt, rel_cursor) = sql::current_statement(doc, cursor);
        let scope = sql::analyse_statement(stmt);
        let Some(target) = sql::hover_target(stmt, rel_cursor) else {
            return Json::Null;
        };

        match self.resolve_hover(&scope, &target) {
            Some(markdown) => json!({
                "contents": {
                    "kind": "markdown",
                    "value": markdown
                }
            }),
            None => Json::Null,
        }
    }

    // -----------------------------------------------------------------------
    // Completion builders
    // -----------------------------------------------------------------------

    fn complete_qualified(&mut self, scope: &StatementScope, chain: &[String], prefix: &str, out: &mut Vec<Candidate>) {
        // 1. Single qualifier might be an alias, CTE, or table name in scope (`o.<col>`).
        if let [qualifier] = chain
            && let Some(target) = scope.resolve(qualifier)
        {
            match target {
                AliasTarget::Cte(cte) => {
                    for col in &cte.columns {
                        push_if_match(out, col, KIND_FIELD, format!("CTE column ({})", cte.name), None, prefix);
                    }
                    return;
                }
                AliasTarget::Table(table_path) => {
                    let resolved = self.canonical_path(table_path);
                    let cols = self.children_of(&resolved, true);
                    let table_label = resolved.join(".");
                    for node in cols.into_iter().filter(|n| n.kind == NodeKind::Column) {
                        let detail = if node.detail.is_empty() {
                            table_label.clone()
                        } else {
                            format!("{} ({table_label})", node.detail)
                        };
                        push_if_match(out, &node.name, KIND_FIELD, detail, None, prefix);
                    }
                    if !out.is_empty() {
                        return;
                    }
                }
            }
        }

        // 2. Otherwise walk the catalog hierarchy (`catalog.schema.table`).
        let resolved_chain = self.canonical_path(chain);
        let allow_fetch =
            self.is_local_backend() || self.is_relation(&resolved_chain) || self.is_cached_parent(&resolved_chain);
        let children = self.children_of(&resolved_chain, allow_fetch);
        for node in children {
            let kind = completion_kind(node.kind);
            let detail = if node.detail.is_empty() {
                kind_label(node.kind).to_string()
            } else {
                node.detail.clone()
            };
            push_if_match(out, &node.name, kind, detail, None, prefix);
        }
    }

    fn complete_tables(&mut self, scope: &StatementScope, prefix: &str, out: &mut Vec<Candidate>) {
        // CTEs defined in this statement.
        for cte in &scope.ctes {
            push_if_match(out, &cte.name, KIND_INTERFACE, "CTE".into(), None, prefix);
        }

        // Root items (catalogs on Databricks; tables/views on SQLite).
        let root = self.children_of(&[], true);
        for node in root {
            let detail = if node.detail.is_empty() {
                kind_label(node.kind).to_string()
            } else {
                node.detail.clone()
            };
            push_if_match(out, &node.name, completion_kind(node.kind), detail, None, prefix);
        }

        // Cached tables and views anywhere in the cache, so typing `FROM ord`
        // immediately suggests `main.sales.orders` without typing `main.sales.` first.
        let cached_relations: Vec<(Vec<String>, CatalogNode)> = self
            .cache
            .entries()
            .flat_map(|(parent, nodes)| {
                nodes
                    .iter()
                    .filter(|n| matches!(n.kind, NodeKind::Table | NodeKind::View))
                    .map(move |n| {
                        let mut full = parent.clone();
                        full.push(n.name.clone());
                        (full, n.clone())
                    })
            })
            .collect();

        for (full_path, node) in cached_relations {
            let qualified = full_path.join(".");
            // Match against either the short table name or the qualified name.
            let rank = match_rank(&node.name, prefix).or_else(|| match_rank(&qualified, prefix));
            if let Some(rank) = rank {
                let detail = if node.detail.is_empty() {
                    kind_label(node.kind).to_string()
                } else {
                    node.detail
                };
                let filter_text = if qualified == node.name {
                    None
                } else {
                    Some(format!("{} {qualified}", node.name))
                };
                out.push(Candidate {
                    label: qualified,
                    kind: completion_kind(node.kind),
                    detail,
                    filter_text,
                    rank,
                });
            }
        }
    }

    fn complete_columns(&mut self, scope: &StatementScope, prefix: &str, out: &mut Vec<Candidate>) {
        // Aliases in scope (`o`, `c`, ...) so `SELECT o` offers the alias too.
        for table in &scope.tables {
            if let Some(alias) = &table.alias {
                push_if_match(out, alias, KIND_VARIABLE, table.path.join("."), None, prefix);
            }
        }

        // Columns of every table referenced in the statement.
        let table_paths: Vec<(Vec<String>, String)> = scope
            .tables
            .iter()
            .map(|t| {
                let tag = t.alias.clone().unwrap_or_else(|| t.path.join("."));
                (t.path.clone(), tag)
            })
            .collect();

        for (raw_path, tag) in table_paths {
            if let [single] = raw_path.as_slice()
                && let Some(cte) = scope.ctes.iter().find(|c| c.name.eq_ignore_ascii_case(single))
            {
                for col in &cte.columns {
                    push_if_match(out, col, KIND_FIELD, format!("CTE column ({tag})"), None, prefix);
                }
                continue;
            }
            let resolved = self.canonical_path(&raw_path);
            let cols = self.children_of(&resolved, true);
            for node in cols.into_iter().filter(|n| n.kind == NodeKind::Column) {
                let detail = if node.detail.is_empty() {
                    tag.clone()
                } else {
                    format!("{} ({tag})", node.detail)
                };
                push_if_match(out, &node.name, KIND_FIELD, detail, None, prefix);
            }
        }

        // If no tables are in scope yet, offer root catalog items so completion
        // is still useful at the start of a query.
        if scope.tables.is_empty() && scope.ctes.is_empty() {
            let root = self.children_of(&[], true);
            for node in root {
                push_if_match(
                    out,
                    &node.name,
                    completion_kind(node.kind),
                    kind_label(node.kind).to_string(),
                    None,
                    prefix,
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // Hover resolution
    // -----------------------------------------------------------------------

    fn resolve_hover(&mut self, scope: &StatementScope, target: &HoverTarget) -> Option<String> {
        // 1. Qualified hover: `alias.col` or `catalog.schema.table` or `catalog.schema.table.col`.
        if !target.chain.is_empty() {
            if let [qualifier] = target.chain.as_slice()
                && let Some(resolved) = scope.resolve(qualifier)
            {
                match resolved {
                    AliasTarget::Cte(cte) => {
                        if cte.columns.iter().any(|c| c.eq_ignore_ascii_case(&target.word)) {
                            return Some(format!("**CTE column** `{}` — in `{}`", target.word, cte.name));
                        }
                    }
                    AliasTarget::Table(table_path) => {
                        let resolved_table = self.canonical_path(table_path);
                        if let Some(card) = self.hover_column_in(&resolved_table, &target.word) {
                            return Some(card);
                        }
                    }
                }
            }

            let mut full = target.chain.clone();
            full.push(target.word.clone());
            let canonical = self.canonical_path(&full);
            if let Some(card) = self.hover_catalog_object(&canonical) {
                return Some(card);
            }

            // Maybe `chain` is a table path (`main.sales.orders`) and `word` is a column.
            let canonical_parent = self.canonical_path(&target.chain);
            if let Some(card) = self.hover_column_in(&canonical_parent, &target.word) {
                return Some(card);
            }
            return None;
        }

        // 2. Unqualified hover: alias, CTE, column of an in-scope table, or catalog object.
        if let Some(resolved) = scope.resolve(&target.word) {
            match resolved {
                AliasTarget::Cte(cte) => return Some(format_cte_hover(cte)),
                AliasTarget::Table(table_path) => {
                    let canonical = self.canonical_path(table_path);
                    if let Some(card) = self.hover_relation_card(&canonical, Some(&target.word)) {
                        return Some(card);
                    }
                }
            }
        }

        // Check unqualified columns across tables in scope.
        let in_scope: Vec<Vec<String>> = scope.tables.iter().map(|t| t.path.clone()).collect();
        for raw_path in in_scope {
            let canonical = self.canonical_path(&raw_path);
            if let Some(card) = self.hover_column_in(&canonical, &target.word) {
                return Some(card);
            }
        }

        // Fallback: top-level catalog object (e.g. a SQLite table or Databricks catalog).
        let canonical = self.canonical_path(std::slice::from_ref(&target.word));
        self.hover_catalog_object(&canonical)
    }

    fn hover_column_in(&mut self, table_path: &[String], col_name: &str) -> Option<String> {
        let cols = self.children_of(table_path, true);
        let col = cols
            .into_iter()
            .find(|n| n.kind == NodeKind::Column && n.name.eq_ignore_ascii_case(col_name))?;
        let type_part = if col.detail.is_empty() {
            String::new()
        } else {
            format!(" (`{}`)", col.detail)
        };
        Some(format!(
            "**column** `{}`{type_part} — in `{}`",
            col.name,
            table_path.join(".")
        ))
    }

    fn hover_catalog_object(&mut self, path: &[String]) -> Option<String> {
        let (name, parent) = path.split_last()?;
        let siblings = self.children_of(parent, parent.is_empty());
        let Some(node) = siblings.into_iter().find(|n| n.name.eq_ignore_ascii_case(name)) else {
            // Even when the parent schema has not been listed yet, a 3-part
            // table path can still be described directly via its columns.
            if self.is_relation(path) || self.cache.get(path).is_some() {
                return self.hover_relation_card(path, None);
            }
            return None;
        };

        match node.kind {
            NodeKind::Table | NodeKind::View => self.hover_relation_card(path, None),
            NodeKind::Column => {
                let type_part = if node.detail.is_empty() {
                    String::new()
                } else {
                    format!(" (`{}`)", node.detail)
                };
                Some(format!(
                    "**column** `{}`{type_part} — in `{}`",
                    node.name,
                    parent.join(".")
                ))
            }
            NodeKind::Catalog | NodeKind::Schema => {
                let mut md = format!("**{}** `{}`", kind_label(node.kind), path.join("."));
                if !node.detail.is_empty() {
                    md.push_str(&format!("\n\n{}", node.detail));
                }
                if let Some(children) = self.cache.get(path) {
                    md.push_str(&format!("\n\n*{} cached entries*", children.len()));
                }
                Some(md)
            }
        }
    }

    fn hover_relation_card(&mut self, path: &[String], alias: Option<&str>) -> Option<String> {
        let cols = self.children_of(path, true);
        let node_info = path.split_last().and_then(|(name, parent)| {
            self.cache
                .get(parent)
                .and_then(|sibs| sibs.into_iter().find(|n| n.name.eq_ignore_ascii_case(name)))
        });
        if cols.is_empty() && node_info.is_none() {
            return None;
        }
        let kind = node_info.as_ref().map_or("table", |n| kind_label(n.kind));
        let mut md = match alias {
            Some(a) if !path.last().is_some_and(|last| last.eq_ignore_ascii_case(a)) => {
                format!("**{kind}** `{}` *(alias `{a}`)*", path.join("."))
            }
            _ => format!("**{kind}** `{}`", path.join(".")),
        };
        if let Some(node) = node_info
            && !node.detail.is_empty()
        {
            md.push_str(&format!("\n\n{}", node.detail));
        }
        let col_nodes: Vec<&CatalogNode> = cols.iter().filter(|n| n.kind == NodeKind::Column).collect();
        if !col_nodes.is_empty() {
            md.push_str("\n\n");
            for col in col_nodes.iter().take(MAX_HOVER_COLUMNS) {
                if col.detail.is_empty() {
                    md.push_str(&format!("- `{}`\n", col.name));
                } else {
                    md.push_str(&format!("- `{}`: `{}`\n", col.name, col.detail));
                }
            }
            if col_nodes.len() > MAX_HOVER_COLUMNS {
                md.push_str(&format!(
                    "\n*… and {} more columns*",
                    col_nodes.len() - MAX_HOVER_COLUMNS
                ));
            }
        }
        Some(md.trim_end().to_string())
    }

    // -----------------------------------------------------------------------
    // Cache + lazy backend lookup helpers
    // -----------------------------------------------------------------------

    /// Without a backend the cache is all there is; assume SQL as before.
    fn speaks_sql(&self) -> bool {
        self.backend.as_ref().is_none_or(|b| b.supports_sql_lsp())
    }

    /// Relations and columns whose names match `prefix`: everything cached,
    /// plus the columns of any relation the document names.
    fn complete_names(&mut self, doc: &str, prefix: &str, out: &mut Vec<Candidate>) {
        for node in self.children_of(&[], true) {
            push_if_match(
                out,
                &node.name,
                completion_kind(node.kind),
                kind_label(node.kind).into(),
                None,
                prefix,
            );
            // Fetch the columns of a relation the document names, so its
            // fields are offered from the first keystroke.
            let named = doc
                .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '@')))
                .any(|word| word == node.name);
            if named && node.has_children {
                self.children_of(std::slice::from_ref(&node.name), true);
            }
        }
        for (_, nodes) in self.cache.entries() {
            for node in nodes {
                let detail = match node.kind {
                    NodeKind::Column => node.detail.clone(),
                    kind => kind_label(kind).to_string(),
                };
                push_if_match(out, &node.name, completion_kind(node.kind), detail, None, prefix);
            }
        }
    }

    fn is_local_backend(&self) -> bool {
        self.backend.as_ref().is_some_and(|b| b.cache_name().is_none())
    }

    fn is_relation(&self, path: &[String]) -> bool {
        self.backend.as_ref().is_some_and(|b| b.relation_sql(path).is_some())
    }

    /// True if `path` exists as a child entry in an already-cached parent
    /// (meaning the user opened or pinned its parent).
    fn is_cached_parent(&self, path: &[String]) -> bool {
        let Some((name, parent)) = path.split_last() else {
            return true;
        };
        self.cache
            .get(parent)
            .is_some_and(|nodes| nodes.iter().any(|n| n.name.eq_ignore_ascii_case(name)))
    }

    /// Match `raw` path segments case-insensitively against cached names so
    /// typing `MAIN.SALES.ORDERS` resolves to `main.sales.orders`.
    fn canonical_path(&self, raw: &[String]) -> Vec<String> {
        let mut resolved = Vec::with_capacity(raw.len());
        for segment in raw {
            let matched = self.cache.get(&resolved).and_then(|nodes| {
                nodes
                    .into_iter()
                    .find(|n| n.name.eq_ignore_ascii_case(segment))
                    .map(|n| n.name)
            });
            resolved.push(matched.unwrap_or_else(|| segment.clone()));
        }
        resolved
    }

    fn children_of(&mut self, path: &[String], allow_fetch: bool) -> Vec<CatalogNode> {
        if let Some(nodes) = self.cache.get(path) {
            return nodes;
        }
        if !allow_fetch || self.failed_paths.contains(path) {
            return Vec::new();
        }
        let Some(backend) = self.backend.as_mut() else {
            return Vec::new();
        };
        match worker::children(backend.as_mut(), Some(&mut self.cache), path, false) {
            Ok(nodes) => nodes,
            Err(_) => {
                self.failed_paths.insert(path.to_vec());
                Vec::new()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Completion items and smartcase matching
// ---------------------------------------------------------------------------

struct Candidate {
    label: String,
    kind: u64,
    detail: String,
    filter_text: Option<String>,
    /// 0 = prefix match, 1 = substring match.
    rank: u8,
}

impl Candidate {
    fn sort_key(&self) -> (u8, String) {
        (self.rank, self.label.to_ascii_lowercase())
    }

    fn into_json(self) -> Json {
        let mut obj = json!({
            "label": self.label,
            "kind": self.kind,
            "detail": self.detail,
        });
        if let Some(filter) = self.filter_text {
            obj["filterText"] = Json::String(filter);
        }
        obj
    }
}

/// Deduplicate by (label, kind), rank prefix hits ahead of substring hits, and cap.
fn completion_list(mut raw_items: Vec<Candidate>) -> Json {
    raw_items.sort_by_key(|a| a.sort_key());
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    let mut deduped = Vec::new();
    for item in raw_items {
        if seen.insert((item.label.clone(), item.kind)) {
            deduped.push(item);
        }
    }
    let is_incomplete = deduped.len() > MAX_COMPLETIONS;
    let items: Vec<Json> = deduped
        .into_iter()
        .take(MAX_COMPLETIONS)
        .map(Candidate::into_json)
        .collect();
    json!({
        "isIncomplete": is_incomplete,
        "items": items
    })
}

/// The partial name just before `cursor`, such as `cust` in `FROM cust`.
fn word_before(doc: &str, cursor: usize) -> String {
    let before = doc.get(..cursor).unwrap_or(doc);
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '.' | '@' | '-'))
        .last()
        .map_or(before.len(), |(i, _)| i);
    before[start..].to_string()
}

fn push_if_match(
    out: &mut Vec<Candidate>,
    label: &str,
    kind: u64,
    detail: String,
    filter_text: Option<String>,
    prefix: &str,
) {
    if let Some(rank) = match_rank(label, prefix) {
        out.push(Candidate {
            label: label.to_string(),
            kind,
            detail,
            filter_text,
            rank,
        });
    }
}

/// Smartcase match: prefix matches rank 0, substring matches rank 1.
fn match_rank(candidate: &str, prefix: &str) -> Option<u8> {
    if prefix.is_empty() {
        return Some(0);
    }
    let case_sensitive = prefix.chars().any(char::is_uppercase);
    if case_sensitive {
        if candidate.starts_with(prefix) {
            Some(0)
        } else if candidate.contains(prefix) {
            Some(1)
        } else {
            None
        }
    } else {
        let lower = candidate.to_lowercase();
        if lower.starts_with(prefix) {
            Some(0)
        } else if lower.contains(prefix) {
            Some(1)
        } else {
            None
        }
    }
}

fn completion_kind(kind: NodeKind) -> u64 {
    match kind {
        NodeKind::Catalog | NodeKind::Schema => KIND_MODULE,
        NodeKind::Table => KIND_CLASS,
        NodeKind::View => KIND_INTERFACE,
        NodeKind::Column => KIND_FIELD,
    }
}

fn kind_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Catalog => "catalog",
        NodeKind::Schema => "schema",
        NodeKind::Table => "table",
        NodeKind::View => "view",
        NodeKind::Column => "column",
    }
}

fn format_cte_hover(cte: &Cte) -> String {
    let mut md = format!("**CTE** `{}`", cte.name);
    if !cte.columns.is_empty() {
        md.push_str("\n\n");
        for col in cte.columns.iter().take(MAX_HOVER_COLUMNS) {
            md.push_str(&format!("- `{col}`\n"));
        }
    }
    md.trim_end().to_string()
}

// ---------------------------------------------------------------------------
// LSP Content-Length framing over stdio
// ---------------------------------------------------------------------------

/// Read one `Content-Length`-framed JSON-RPC message. Returns `Ok(None)` at EOF.
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<Json>> {
    let mut content_length: Option<usize> = None;
    let mut header = String::new();

    loop {
        header.clear();
        let read = input.read_line(&mut header)?;
        if read == 0 {
            return Ok(None);
        }
        let line = header.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            let len: usize = value
                .trim()
                .parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length"))?;
            if len > MAX_MESSAGE_BYTES {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "LSP message too large"));
            }
            content_length = Some(len);
        }
    }

    let length = content_length.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    let mut body = vec![0u8; length];
    input.read_exact(&mut body)?;
    let parsed = serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(parsed))
}

/// Write one `Content-Length`-framed JSON-RPC message and flush immediately.
pub fn write_message(output: &mut impl Write, message: &Json) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

fn rpc_ok(id: Json, result: Json) -> Json {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn rpc_error(id: Json, code: i64, message: &str) -> Json {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}
