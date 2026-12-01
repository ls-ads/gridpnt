//! The names a MongoDB aggregation binds, for definition, references,
//! highlights, rename and completion. (EDIT-005)
//!
//! - Variables, used as `$$name`: `$let`'s `vars`, the `as` of `$map` and
//!   `$filter`, `$lookup`'s `let` (seen in its `pipeline`), and a command
//!   document's `let` (seen everywhere in it).
//! - Fields a stage makes, used by the stages after it as `"$name"` or as
//!   keys of `$match`, `$sort` and `$project`: `$lookup`'s and
//!   `$graphLookup`'s `as`, `$unwind`'s `includeArrayIndex`, `$count`,
//!   the outputs of `$group`, `$addFields`, `$set`, `$bucket`,
//!   `$bucketAuto`, `$setWindowFields` and `$facet`, and the computed
//!   fields of `$project`.
//!
//! A `$lookup` or `$unionWith` pipeline reads another collection, so the
//! fields made before it are not seen inside it; a `$facet` pipeline is.

use std::ops::Range;

use super::lexer::{ARRAY, OBJECT, SHELL};
use super::stmt::Stmt;
use super::tree::{self, NodeAt, Spot, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    Variable,
    Field,
}

/// One bound name: where it is defined, used, and seen.
#[derive(Debug, Clone)]
pub struct Binding {
    pub kind: BindingKind,
    pub name: String,
    /// The name where it is defined, in statement offsets.
    pub definition: Range<usize>,
    /// Whether the definition is a key written without quotes.
    pub bare: bool,
    /// The name where it is used.
    pub uses: Vec<Range<usize>>,
    /// Where it can be used.
    pub scope: Vec<Range<usize>>,
}

impl Binding {
    /// The definition and every use.
    pub fn ranges(&self) -> impl Iterator<Item = &Range<usize>> {
        std::iter::once(&self.definition).chain(&self.uses)
    }

    fn contains(&self, offset: usize) -> bool {
        self.ranges().any(|range| range.start <= offset && offset <= range.end)
    }
}

/// Every binding in a MongoDB statement.
pub fn bindings(stmt: &Stmt<'_>) -> Vec<Binding> {
    if !stmt.language.shell {
        return Vec::new();
    }
    let Some(top) = tree::top(stmt.tree()) else {
        return Vec::new();
    };
    let mut walker = Walker {
        text: stmt.text(),
        found: Vec::new(),
    };
    match top {
        Value::Node(node) if node.item.kind == SHELL => {
            let shell = tree::shell(node);
            for call in &shell.calls {
                let Some(arguments) = call.arguments else { continue };
                for (index, argument) in tree::elements(arguments).into_iter().enumerate() {
                    if call.name() == "aggregate" && index == 0 && argument.kind() == ARRAY {
                        walker.pipeline(argument.node().unwrap_or(arguments), &[], &[]);
                    } else {
                        walker.value(argument, &[]);
                    }
                }
            }
        }
        Value::Node(node) if node.item.kind == OBJECT => {
            // A command's `let` is seen everywhere in it.
            let whole = 0..stmt.text().len();
            let mut scope = Vec::new();
            if let Some(lets) = tree::member_named(node, "let").and_then(|m| m.value?.object()) {
                scope = walker.define_variables(lets, &[], std::slice::from_ref(&whole));
            }
            for member in tree::members(node) {
                let Some(value) = member.value else { continue };
                match member.name().as_deref() {
                    Some("let") => {}
                    Some("pipeline") if value.kind() == ARRAY => {
                        walker.pipeline(value.node().unwrap_or(node), &scope, &[]);
                    }
                    _ => walker.value(value, &scope),
                }
            }
        }
        _ => {}
    }
    walker.found
}

struct Walker<'a> {
    text: &'a str,
    found: Vec<Binding>,
}

impl Walker<'_> {
    /// Define the variables of an object of variables (`vars`, `let`),
    /// seen in `scope`. Their values are read in `outer`.
    fn define_variables(&mut self, object: NodeAt<'_>, outer: &[usize], scope: &[Range<usize>]) -> Vec<usize> {
        let mut ids = outer.to_vec();
        for member in tree::members(object) {
            if let Some(value) = member.value {
                self.value(value, outer);
            }
            let (Some(name), Some(key)) = (member.name(), member.key) else {
                continue;
            };
            self.found.push(Binding {
                kind: BindingKind::Variable,
                name,
                definition: tree::content(key),
                bare: !key.item.text.starts_with(['"', '\'']),
                uses: Vec::new(),
                scope: scope.to_vec(),
            });
            ids.push(self.found.len() - 1);
        }
        ids
    }

    /// Read a value: its variable uses, and the variables it binds.
    fn value(&mut self, value: Value<'_>, scope: &[usize]) {
        match value {
            Value::Token(token) if value.is_string() => {
                let range = tree::content(token);
                let text = &self.text[range.clone()];
                if let Some(rest) = text.strip_prefix("$$") {
                    let name = rest.split('.').next().unwrap_or(rest);
                    let found = scope
                        .iter()
                        .rev()
                        .copied()
                        .find(|&id| self.found[id].kind == BindingKind::Variable && self.found[id].name == name);
                    if let Some(id) = found {
                        let start = range.start + 2;
                        self.found[id].uses.push(start..start + name.len());
                    }
                }
            }
            Value::Node(node) if node.item.kind == OBJECT => {
                for member in tree::members(node) {
                    let Some(inner) = member.value else { continue };
                    match (member.name().as_deref(), inner.object()) {
                        (Some("$let"), Some(spec)) => self.let_(spec, scope),
                        (Some("$map" | "$filter"), Some(spec)) => self.each(spec, scope),
                        (Some("$lookup"), Some(spec)) => self.lookup(spec, scope),
                        _ => self.value(inner, scope),
                    }
                }
            }
            Value::Node(node) => {
                for part in tree::children(node) {
                    if part.node().is_some() || part.is_string() {
                        self.value(part, scope);
                    }
                }
            }
            Value::Token(_) => {}
        }
    }

    fn let_(&mut self, spec: NodeAt<'_>, scope: &[usize]) {
        let body = tree::member_named(spec, "in").and_then(|m| m.value);
        let seen: Vec<Range<usize>> = body.iter().map(Value::range).collect();
        let inner = match tree::member_named(spec, "vars").and_then(|m| m.value?.object()) {
            Some(vars) => self.define_variables(vars, scope, &seen),
            None => scope.to_vec(),
        };
        if let Some(body) = body {
            self.value(body, &inner);
        }
    }

    /// `$map` and `$filter`: `as` names each item in `in`, `cond` and
    /// `limit`.
    fn each(&mut self, spec: NodeAt<'_>, scope: &[usize]) {
        let mut inner = scope.to_vec();
        let parts: Vec<_> = tree::members(spec);
        let seen: Vec<Range<usize>> = parts
            .iter()
            .filter(|m| matches!(m.name().as_deref(), Some("in" | "cond" | "limit")))
            .filter_map(|m| m.value.map(|v| v.range()))
            .collect();
        if let Some(token) = tree::member_named(spec, "as").and_then(|m| m.value?.token())
            && Value::Token(token).is_string()
        {
            self.found.push(Binding {
                kind: BindingKind::Variable,
                name: super::parser::unquote(&token.item.text),
                definition: tree::content(token),
                bare: false,
                uses: Vec::new(),
                scope: seen,
            });
            inner.push(self.found.len() - 1);
        }
        for member in parts {
            let Some(value) = member.value else { continue };
            match member.name().as_deref() {
                Some("as") => {}
                Some("in" | "cond" | "limit") => self.value(value, &inner),
                _ => self.value(value, scope),
            }
        }
    }

    /// `$lookup`: `let` names values for `pipeline`, which reads another
    /// collection.
    fn lookup(&mut self, spec: NodeAt<'_>, scope: &[usize]) {
        let pipeline = tree::member_named(spec, "pipeline").and_then(|m| m.value);
        let seen: Vec<Range<usize>> = pipeline.iter().map(Value::range).collect();
        let inner = match tree::member_named(spec, "let").and_then(|m| m.value?.object()) {
            Some(lets) => self.define_variables(lets, scope, &seen),
            None => scope.to_vec(),
        };
        for member in tree::members(spec) {
            let Some(value) = member.value else { continue };
            match member.name().as_deref() {
                Some("let") => {}
                Some("pipeline") if value.kind() == ARRAY => {
                    self.pipeline(value.node().unwrap_or(spec), &inner, &[]);
                }
                _ => self.value(value, scope),
            }
        }
    }

    /// A pipeline's stages, in order: each sees the fields made before it.
    /// `made` holds fields made before the pipeline that it sees.
    fn pipeline(&mut self, list: NodeAt<'_>, scope: &[usize], made: &[usize]) {
        let end = list.start + list.item.len();
        let mut made = made.to_vec();
        for stage in tree::elements(list) {
            let Some(object) = stage.object() else {
                self.value(stage, scope);
                continue;
            };
            let Some(member) = tree::members(object).into_iter().next() else {
                continue;
            };
            let (Some(name), Some(argument)) = (member.name(), member.value) else {
                continue;
            };
            // Uses first: a stage reads what came before it.
            self.field_uses(&name, argument, &made);
            match (name.as_str(), argument.object()) {
                ("$lookup", Some(spec)) => self.lookup(spec, scope),
                ("$unionWith", Some(spec)) => {
                    for inner in tree::members(spec) {
                        if let Some(value) = inner.value {
                            if inner.name().as_deref() == Some("pipeline") && value.kind() == ARRAY {
                                self.pipeline(value.node().unwrap_or(spec), scope, &[]);
                            } else {
                                self.value(value, scope);
                            }
                        }
                    }
                }
                ("$facet", Some(spec)) => {
                    for facet in tree::members(spec) {
                        if let Some(value) = facet.value.filter(|v| v.kind() == ARRAY) {
                            self.pipeline(value.node().unwrap_or(spec), scope, &made);
                        }
                    }
                }
                _ => self.value(argument, scope),
            }
            let seen = stage.range().end..end;
            for (name, range, bare) in made_by(&name, argument) {
                self.found.push(Binding {
                    kind: BindingKind::Field,
                    name,
                    definition: range,
                    bare,
                    uses: Vec::new(),
                    scope: vec![seen.clone()],
                });
                made.push(self.found.len() - 1);
            }
        }
    }

    /// The uses, in one stage, of fields made by earlier ones: `"$name"`
    /// strings, and keys of `$match`, `$sort` and `$project`.
    fn field_uses(&mut self, stage: &str, argument: Value<'_>, made: &[usize]) {
        if made.is_empty() {
            return;
        }
        if matches!(stage, "$lookup" | "$unionWith") {
            // Their pipelines read another collection; only `localField`.
            if let Some(spec) = argument.object()
                && let Some(local) = tree::member_named(spec, "localField").and_then(|m| m.value?.token())
            {
                self.use_field(tree::content(local), false, made);
            }
            return;
        }
        if matches!(stage, "$match" | "$sort" | "$project")
            && let Some(object) = argument.object()
        {
            for member in tree::members(object) {
                if let Some(key) = member.key {
                    self.use_field(tree::content(key), false, made);
                }
            }
        }
        if stage == "$unset" {
            for value in std::iter::once(argument).chain(argument.list().map(tree::elements).unwrap_or_default()) {
                if let Some(token) = value.token().filter(|_| value.is_string()) {
                    self.use_field(tree::content(token), false, made);
                }
            }
        }
        self.dollar_uses(argument, made);
    }

    fn dollar_uses(&mut self, value: Value<'_>, made: &[usize]) {
        match value {
            Value::Token(token) if value.is_string() => self.use_field(tree::content(token), true, made),
            Value::Node(node) => {
                for part in tree::children(node) {
                    self.dollar_uses(part, made);
                }
            }
            Value::Token(_) => {}
        }
    }

    /// `range` names a field: `$name...` when `dollar`, else `name...`.
    fn use_field(&mut self, range: Range<usize>, dollar: bool, made: &[usize]) {
        let text = &self.text[range.clone()];
        let rest = if dollar {
            match text.strip_prefix('$') {
                Some(rest) if !rest.starts_with('$') => rest,
                _ => return,
            }
        } else {
            text
        };
        let name = rest.split('.').next().unwrap_or(rest);
        let found = made.iter().rev().copied().find(|&id| self.found[id].name == name);
        if let Some(id) = found {
            let start = range.start + usize::from(dollar);
            self.found[id].uses.push(start..start + name.len());
        }
    }
}

/// The fields a stage makes: name, where it is written, and whether it is
/// a bare key.
fn made_by(stage: &str, argument: Value<'_>) -> Vec<(String, Range<usize>, bool)> {
    let string_of = |object: NodeAt<'_>, key: &str| {
        tree::member_named(object, key)
            .and_then(|m| m.value?.token())
            .filter(|t| t.item.kind == crate::lsp::syntax::SyntaxKind::STRING)
            .map(|t| (super::parser::unquote(&t.item.text), tree::content(t), false))
    };
    let keys_of = |object: NodeAt<'_>, skip: &[&str]| -> Vec<(String, Range<usize>, bool)> {
        tree::members(object)
            .into_iter()
            .filter_map(|m| {
                let name = m.name()?;
                let key = m.key?;
                (!skip.contains(&name.as_str()) && !name.starts_with('$')).then(|| {
                    let bare = !key.item.text.starts_with(['"', '\'']);
                    (name, tree::content(key), bare)
                })
            })
            .collect()
    };
    let output_of = |object: NodeAt<'_>| {
        tree::member_named(object, "output")
            .and_then(|m| m.value?.object())
            .map(|o| keys_of(o, &[]))
            .unwrap_or_default()
    };
    match (stage, argument.object()) {
        ("$lookup" | "$graphLookup", Some(spec)) => {
            let mut out: Vec<_> = string_of(spec, "as").into_iter().collect();
            out.extend(string_of(spec, "depthField"));
            out
        }
        ("$unwind", Some(spec)) => string_of(spec, "includeArrayIndex").into_iter().collect(),
        ("$count", None) => argument
            .token()
            .filter(|_| argument.is_string())
            .map(|t| vec![(super::parser::unquote(&t.item.text), tree::content(t), false)])
            .unwrap_or_default(),
        ("$group", Some(spec)) => keys_of(spec, &["_id"]),
        ("$addFields" | "$set" | "$facet", Some(spec)) => keys_of(spec, &[]),
        ("$bucket" | "$bucketAuto" | "$setWindowFields", Some(spec)) => output_of(spec),
        ("$project", Some(spec)) => tree::members(spec)
            .into_iter()
            .filter(|m| {
                // `1`, `0`, `true` and `false` keep or drop a field; anything
                // else computes one.
                !m.value
                    .is_some_and(|v| matches!(v.text(), Some("0" | "1" | "true" | "false")))
            })
            .filter_map(|m| {
                let name = m.name()?;
                let key = m.key?;
                (!name.starts_with('$')).then(|| (name, tree::content(key), !key.item.text.starts_with(['"', '\''])))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The binding whose name is at `offset` (statement offsets).
pub fn at(stmt: &Stmt<'_>, offset: usize) -> Option<Binding> {
    bindings(stmt).into_iter().find(|binding| binding.contains(offset))
}

/// The variables seen at a spot, for completion.
pub fn variables_at(stmt: &Stmt<'_>, spot: &Spot<'_>) -> Vec<String> {
    seen_at(stmt, spot, BindingKind::Variable)
}

/// The fields earlier stages made, seen at a spot, for completion.
pub fn fields_before(stmt: &Stmt<'_>, spot: &Spot<'_>) -> Vec<String> {
    seen_at(stmt, spot, BindingKind::Field)
}

fn seen_at(stmt: &Stmt<'_>, spot: &Spot<'_>, kind: BindingKind) -> Vec<String> {
    let offset = spot.range.start;
    let mut names: Vec<String> = Vec::new();
    for binding in bindings(stmt) {
        let seen = binding
            .scope
            .iter()
            .any(|range| range.start <= offset && offset <= range.end);
        if binding.kind == kind && seen && !names.contains(&binding.name) {
            names.push(binding.name);
        }
    }
    names
}

/// Whether `name` can stand for a variable: MongoDB's user variables start
/// with a lower-case letter (or a letter outside ASCII) and hold letters,
/// digits and `_`.
pub fn valid_variable(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || (!c.is_ascii() && c.is_alphabetic()))
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// Whether `name` can be a field's name in a pipeline.
pub fn valid_field(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('$') && !name.contains('.') && !name.contains('\0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::analysis::Statement;
    use crate::lsp::json::lang::mql;
    use crate::lsp::json::parser::parse;
    use std::sync::Arc;

    fn statement(text: &str) -> Statement {
        let (tree, errors) = parse(text, true);
        Statement {
            range: 0..text.len(),
            text: text.into(),
            verdict: Arc::new(crate::guard::classify_in(crate::guard::QueryLanguage::Mql, text)),
            tree,
            errors: errors.into(),
        }
    }

    fn named<'a>(text: &'a str, found: &[Binding], name: &str) -> Vec<&'a str> {
        let binding = found.iter().find(|b| b.name == name).expect("bound");
        binding.ranges().map(|r| &text[r.clone()]).collect()
    }

    #[test]
    fn variables_are_bound_where_they_are_seen() {
        let text = "db.a.aggregate([{$project: {t: {$let: {vars: {total: {$add: ['$p', '$q']}}, in: {$multiply: ['$$total', '$$total.x', '$$NOW']}}}, m: {$map: {input: '$items', as: 'it', in: '$$it.price'}}}}])";
        let statement = statement(text);
        let stmt = Stmt::new(&mql::LANGUAGE, &statement);
        let found = bindings(&stmt);
        assert_eq!(named(text, &found, "total"), ["total", "total", "total"]);
        assert_eq!(named(text, &found, "it"), ["it", "it"]);
        assert!(!found.iter().any(|b| b.name == "NOW"));
    }

    #[test]
    fn fields_made_by_a_stage_are_used_by_later_ones() {
        let text = r#"{"aggregate": "orders", "pipeline": [{"$match": {"inventory": 1}}, {"$lookup": {"from": "stock", "localField": "item", "foreignField": "sku", "as": "inventory"}}, {"$unwind": "$inventory"}, {"$group": {"_id": "$inventory.sku", "total": {"$sum": "$qty"}}}, {"$sort": {"total": -1}}]}"#;
        let statement = statement(text);
        let stmt = Stmt::new(&mql::LANGUAGE, &statement);
        let found = bindings(&stmt);
        // The `$match` before the `$lookup` reads the collection's own field.
        assert_eq!(
            named(text, &found, "inventory"),
            ["inventory", "inventory", "inventory"]
        );
        assert_eq!(named(text, &found, "total"), ["total", "total"]);
        let first_use = text.find("$inventory").unwrap() + 1;
        assert_eq!(at(&stmt, first_use).unwrap().name, "inventory");
    }

    #[test]
    fn lookup_pipelines_see_let_but_not_earlier_fields() {
        let text = "db.o.aggregate([{$set: {f: 1}}, {$lookup: {from: 'w', let: {qty: '$q'}, pipeline: [{$match: {$expr: {$gte: ['$$qty', '$f']}}}], as: 'w'}}])";
        let statement = statement(text);
        let stmt = Stmt::new(&mql::LANGUAGE, &statement);
        let found = bindings(&stmt);
        assert_eq!(named(text, &found, "qty"), ["qty", "qty"]);
        assert_eq!(named(text, &found, "f"), ["f"]);
    }
}
