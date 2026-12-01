//! Hover and signature help. (EDIT-003, EDIT-005, EDIT-008)
//!
//! Hover reads what the name under the cursor stands for from the
//! statement's model: a column shows its type and table, a table or view
//! its columns and description, an alias the table it names, a CTE its
//! columns, a catalog or schema how much of it is cached, a function its
//! signatures and description. Keywords show nothing.

use super::catalog::{self, Lookup};
use super::model::{self, Model, Resolved, Source};
use super::profile::Profile;
use super::service::{statement_at, statement_before};
use super::syntax::*;
use crate::lsp::catalog::Fetch;
use crate::lsp::functions::Function;
use crate::lsp::service::{Hover, Query, SignatureHelp, SignatureInfo};
use crate::lsp::syntax::{Bias, Cover, Element, Node, SyntaxKind};

/// The name token at `rel` (on it, or just after it) and what holds it.
pub fn name_at(tree: &Node, rel: usize) -> Option<Cover<'_>> {
    let is_name = |cover: &Cover<'_>| matches!(cover.token.item.kind, IDENT | SyntaxKind::QUOTED_NAME | FUNCTION_NAME);
    let right = tree.covering(rel, Bias::Right).filter(is_name);
    right.or_else(|| tree.covering(rel, Bias::Left).filter(is_name))
}

/// Where a name stands, from the nodes around its token.
pub struct NamePlace {
    /// The node holding the name (`COLUMN_REF`, `OBJECT_NAME`, `ALIAS`,
    /// `CTE`, ...), past the `NAME` it may be wrapped in.
    pub holder: SyntaxKind,
    /// The holder's parent.
    pub parent: Option<SyntaxKind>,
    /// The names in the holder, and which of them is under the cursor.
    pub parts: Vec<model::Name>,
    pub index: usize,
}

pub fn place(cover: &Cover<'_>) -> Option<NamePlace> {
    let mut ancestors = cover.ancestors().filter(|a| a.item.kind != NAME);
    let holder = ancestors.next()?;
    let parent = ancestors.next().map(|a| a.item.kind);
    let parts = model::names(holder.item, holder.start);
    let token = cover.token_range();
    let index = parts.iter().position(|p| p.range == token)?;
    Some(NamePlace {
        holder: holder.item.kind,
        parent,
        parts,
        index,
    })
}

pub fn hover(profile: &'static Profile, q: &Query<'_>, at: usize) -> Option<Hover> {
    let statement = statement_at(q, at)?;
    let rel = at - statement.start;
    let cover = name_at(statement.tree, rel)?;
    let token_range = statement.doc(cover.token_range());
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let model = statement.model();
    let markdown = if cover.token.item.kind == FUNCTION_NAME {
        function_hover(q, &cover.token.item.text)
    } else {
        name_hover(&model, &lookup, &cover, rel)
            .or_else(|| {
                // A name called as a function (`count(`) that is not a column.
                let quoted = cover.token.item.kind == SyntaxKind::QUOTED_NAME;
                function_hover(q, &model::name_of(&cover.token.item.text, 0, quoted).text)
                    .filter(|_| followed_by_paren(statement.text, cover.token_range().end))
            })
            .or_else(|| system_hover(profile, &cover))
    }?;
    Some(Hover {
        markdown,
        range: Some(token_range),
    })
}

/// The card of one of the engine's own tables or views, named where a
/// table goes (`FROM svv_table_info`).
fn system_hover(profile: &Profile, cover: &Cover<'_>) -> Option<String> {
    let place = place(cover)?;
    if place.holder != OBJECT_NAME || !matches!(place.parent, Some(TABLE_REF) | Some(DESCRIBE_STMT)) {
        return None;
    }
    let written: Vec<String> = texts(&place.parts);
    let full = written.join(".");
    profile
        .grammar
        .system_relations()
        .iter()
        .find(|(name, _)| {
            name.eq_ignore_ascii_case(&full)
                || name
                    .rsplit('.')
                    .next()
                    .is_some_and(|last| written.len() == 1 && last.eq_ignore_ascii_case(&full))
        })
        .map(|(name, about)| format!("**system view** `{name}`\n\n{about}"))
}

fn followed_by_paren(text: &str, end: usize) -> bool {
    text.get(end..).is_some_and(|rest| rest.trim_start().starts_with('('))
}

fn function_hover(q: &Query<'_>, name: &str) -> Option<String> {
    let functions = described(q, name);
    let found = functions.find(name);
    (!found.is_empty()).then(|| function_card(&found))
}

/// The function list with `name` described by the connection first, when
/// the list knows it by name alone (Databricks's `SHOW FUNCTIONS`); the
/// connection is asked once, and briefly waited for. (EDIT-008)
pub fn described(q: &Query<'_>, name: &str) -> std::sync::Arc<crate::lsp::functions::FunctionList> {
    let functions = q.functions();
    let bare = functions.find(name).iter().any(|f| {
        f.description.is_empty() && !f.signatures.is_empty() && f.signatures.iter().all(|s| s.parameters == ["..."])
    });
    let own = q
        .context
        .connection
        .as_ref()
        .is_some_and(|connection| connection.dialect.id == q.context.dialect.id);
    match q.catalog.source() {
        Some(source) if bare && own => source.describe_function(name),
        _ => functions,
    }
}

fn name_hover(model: &Model, lookup: &Lookup<'_>, cover: &Cover<'_>, rel: usize) -> Option<String> {
    let place = place(cover)?;
    let scope = model.scope_at(rel);
    let hovered = place.parts.get(place.index)?.clone();
    match place.holder {
        COLUMN_REF => {
            let parts = &place.parts[..=place.index];
            if place.index + 1 < place.parts.len() {
                // A qualifier: the relation it names, or a catalog object.
                if let Some((id, index)) = model.relation_for(scope, parts) {
                    return relation_hover(model, lookup, id, index, Some(&hovered.text));
                }
                return catalog::object_card(lookup, &lookup.table_path(&texts(parts)));
            }
            column_hover(model, lookup, scope, parts, &hovered)
        }
        OBJECT_NAME => {
            let parts = &place.parts[..=place.index];
            // A table in `FROM` that is a CTE.
            if parts.len() == 1
                && let Some(cte) = model.cte_at(hovered.range.start)
            {
                return Some(cte_card(model, lookup, cte));
            }
            match place.parent {
                Some(TABLE_REF) | Some(DROP_STMT) | Some(TRUNCATE_STMT) | Some(DESCRIBE_STMT) | Some(SHOW_STMT)
                | None => {
                    let full: Vec<String> = texts(&place.parts);
                    if place.index + 1 == place.parts.len() {
                        let path = lookup.table_path(&full);
                        catalog::object_card(lookup, &path)
                    } else {
                        catalog::object_card(lookup, &lookup.view.canonical(&texts(parts)))
                    }
                }
                _ => None,
            }
        }
        ALIAS => {
            // An alias of a table: the table it names.
            let (id, index) = model
                .relation_named(scope.or_else(|| model.scope_at(hovered.range.start)), &hovered.text)
                .or_else(|| relation_with_alias(model, &hovered))?;
            relation_hover(model, lookup, id, index, Some(&hovered.text))
        }
        CTE => model
            .ctes
            .iter()
            .position(|c| c.name.range == hovered.range)
            .map(|cte| cte_card(model, lookup, cte)),
        COLUMN_LIST => {
            // A column of the table an INSERT writes.
            let id = scope?;
            let index = model.scopes[id].relations.iter().position(|r| r.target)?;
            let columns = model.relation_columns(id, index, lookup);
            let column = columns.list.into_iter().find(|c| hovered.is(&c.name))?;
            let relation = &model.scopes[id].relations[index];
            Some(catalog::column_card(
                &column.name,
                &column.detail,
                &relation_label(relation),
            ))
        }
        _ => None,
    }
}

fn texts(names: &[model::Name]) -> Vec<String> {
    names.iter().map(|n| n.text.clone()).collect()
}

fn relation_with_alias(model: &Model, alias: &model::Name) -> Option<(usize, usize)> {
    model.scopes.iter().enumerate().find_map(|(id, scope)| {
        scope
            .relations
            .iter()
            .position(|r| r.alias.as_ref().is_some_and(|a| a.range == alias.range))
            .map(|index| (id, index))
    })
}

/// How a relation is named in a card: its table path, CTE or subquery.
fn relation_label(relation: &model::Relation) -> String {
    let path: Vec<&str> = relation.table.iter().map(|n| n.text.as_str()).collect();
    if path.is_empty() {
        relation.alias.as_ref().map_or("subquery".into(), |a| a.text.clone())
    } else {
        path.join(".")
    }
}

fn column_hover(
    model: &Model,
    lookup: &Lookup<'_>,
    scope: Option<usize>,
    parts: &[model::Name],
    hovered: &model::Name,
) -> Option<String> {
    match model.resolve(scope, parts, lookup) {
        Resolved::Column {
            scope,
            relation,
            column,
        } => {
            let relation = &model.scopes[scope].relations[relation];
            match &relation.source {
                Source::Table(path) => {
                    let table = lookup.table_path(path);
                    Some(catalog::column_card(&column.name, &column.detail, &table.join(".")))
                }
                Source::Cte(cte) => Some(format!(
                    "**CTE column** `{}` — in `{}`",
                    column.name, model.ctes[*cte].name.text
                )),
                _ => Some(catalog::column_card(
                    &column.name,
                    &column.detail,
                    &relation_label(relation),
                )),
            }
        }
        Resolved::Alias { scope, output } => {
            let output = &model.scopes[scope].outputs[output];
            let name = output.name.as_ref().map_or(hovered.text.as_str(), |n| n.text.as_str());
            Some(format!("**alias** `{name}` — a column of this query's result"))
        }
        Resolved::Unknown { .. } => {
            // Perhaps a table or alias named without a column, or a column
            // of a table the cache knows by its full path.
            if let [single] = parts {
                if let Some((id, index)) = model.relation_named(scope, &single.text) {
                    return relation_hover(model, lookup, id, index, Some(&single.text));
                }
                return catalog::object_card(lookup, &lookup.view.canonical(&texts(parts)));
            }
            let (column, table) = parts.split_last()?;
            let path = lookup.table_path(&texts(table));
            let found = lookup
                .children(&path)
                .into_iter()
                .find(|n| n.name.eq_ignore_ascii_case(&column.text))?;
            Some(catalog::column_card(&found.name, &found.detail, &path.join(".")))
        }
    }
}

/// The card of relation `index` of scope `id`, hovered as `alias`.
fn relation_hover(model: &Model, lookup: &Lookup<'_>, id: usize, index: usize, alias: Option<&str>) -> Option<String> {
    let relation = &model.scopes[id].relations[index];
    match &relation.source {
        Source::Table(path) => catalog::relation_card(lookup, &lookup.table_path(path), alias),
        Source::Cte(cte) => Some(cte_card(model, lookup, *cte)),
        _ => {
            let columns = model.relation_columns(id, index, lookup);
            let mut md = format!("**subquery** `{}`", relation_label(relation));
            catalog::push_columns(
                &mut md,
                columns.list.iter().map(|c| (c.name.as_str(), c.detail.as_str())),
            );
            Some(md.trim_end().to_string())
        }
    }
}

/// A CTE's card: its name and columns.
pub fn cte_card(model: &Model, lookup: &Lookup<'_>, cte: usize) -> String {
    let mut md = format!("**CTE** `{}`", model.ctes[cte].name.text);
    let columns = model.cte_columns(cte, lookup);
    catalog::push_columns(
        &mut md,
        columns.list.iter().map(|c| (c.name.as_str(), c.detail.as_str())),
    );
    md.trim_end().to_string()
}

/// A function's hover card: every signature, then its description.
pub fn function_card(found: &[&Function]) -> String {
    let mut md = String::from("```sql\n");
    for function in found {
        for signature in &function.signatures {
            md.push_str(&function.label(signature));
            md.push('\n');
        }
    }
    md.push_str("```");
    if let Some(described) = found.iter().find(|f| !f.description.is_empty()) {
        md.push_str("\n\n");
        md.push_str(&described.description);
    }
    let schemas: Vec<&str> = found.iter().filter_map(|f| f.schema.as_deref()).collect();
    if !schemas.is_empty() {
        md.push_str(&format!("\n\n*user-defined, in `{}`*", schemas.join("`, `")));
    }
    md
}

/// The call the cursor is in, for signature help: the function's name,
/// which argument the cursor is on (from 0), and the call's argument
/// list.
pub fn call_at(tree: &Node, rel: usize) -> Option<(String, usize)> {
    let rel = rel.min(tree.len());
    let cover = tree.covering(rel, Bias::Left)?;
    for at in cover.ancestors() {
        if at.item.kind != ARG_LIST {
            continue;
        }
        // Inside the brackets: after the `(` and not past the `)`.
        let mut offset = at.start;
        let mut open = None;
        let mut close = None;
        let mut commas = 0;
        for child in at.item.children() {
            if let Element::Token(token) = child {
                match token.kind {
                    L_PAREN if open.is_none() => open = Some(offset),
                    R_PAREN => close = Some(offset),
                    COMMA if offset < rel => commas += 1,
                    _ => {}
                }
            }
            offset += child.len();
        }
        let inside = open.is_some_and(|o| o < rel) && close.is_none_or(|c| rel <= c);
        if !inside {
            continue;
        }
        let call = cover
            .ancestors()
            .find(|a| a.start <= at.start && matches!(a.item.kind, CALL_EXPR | CAST_EXPR))?;
        let callee = super::syntax::child(call.item, OBJECT_NAME)?;
        let name = model::names(callee, 0).pop()?.text;
        return Some((name, commas));
    }
    None
}

pub fn signature_help(q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
    let statement = statement_before(q, at)?;
    let (name, argument) = call_at(statement.tree, at - statement.start)?;
    let functions = described(q, &name);
    let found = functions.find(&name);
    let signatures: Vec<SignatureInfo> = found
        .iter()
        .flat_map(|function| {
            function.signatures.iter().map(|signature| SignatureInfo {
                label: function.label(signature),
                documentation: function.description.clone(),
                parameters: signature.parameters.clone(),
            })
        })
        .collect();
    if signatures.is_empty() {
        return None;
    }
    // The first signature with room for the argument being typed.
    let active_signature = signatures
        .iter()
        .position(|s| s.parameters.len() > argument || s.parameters.iter().any(|p| p.contains("...")))
        .unwrap_or(0);
    Some(SignatureHelp {
        signatures,
        active_signature,
        active_parameter: argument,
    })
}
