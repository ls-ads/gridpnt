//! Diagnostics for the JSON languages: syntax errors from the parser, the
//! guard's reasons placed on the key or value they are about, what the
//! schema says (unknown operators, wrong kinds of value), problems in the
//! filters inside strings, and names the cached catalog does not hold.
//! (EDIT-005, EDIT-007)
//!
//! The guard's verdict on each statement is the server's to show, on the
//! statement's first line. To place its reason, each part is checked by
//! the guard on its own (one member, one stage, one argument), so the
//! message is word for word the guard's, and a problem the guard would
//! not refuse is never said to be refused.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

use super::catalog;
use super::lang::mql;
use super::lexer::SHELL;
use super::schema::{Inner, Kind, Shape, Text, kind_of};
use super::stmt::{self, Stmt};
use super::tree::{self, Member, NodeAt, Value};
use super::{meili, odata};
use crate::guard;
use crate::lsp::service::{Diagnostic, Query, Severity};

/// Nesting checked at most; deeper values are the guard's alone.
const MAX_DEPTH: usize = 64;

/// What checking one statement found that does not depend on the catalog,
/// in statement offsets, and the catalog names it uses, to look up anew
/// each time (the catalog changes; the statement's text does not).
#[derive(Default)]
struct Checked {
    found: Vec<Diagnostic>,
    names: Vec<(String, Range<usize>)>,
}

/// What checking found, by the language's name and the statement's text.
type Cache = HashMap<(&'static str, Arc<str>), Arc<Checked>>;

/// Statements already checked. An edit changes one statement, so the rest
/// of a large document is not checked again. (EDIT-009)
fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Most statements kept in the cache; past this it starts afresh.
const CACHED: usize = 20_000;

fn checked(stmt: &Stmt<'_>) -> Arc<Checked> {
    let key = (stmt.language.name, Arc::clone(&stmt.statement.text));
    let lock = |m: &'static Mutex<_>| m.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(found) = lock(cache()).get(&key) {
        return Arc::clone(found);
    }
    let mut checker = Checker {
        stmt,
        out: Checked::default(),
    };
    checker.statement();
    let found = Arc::new(checker.out);
    let mut cache = lock(cache());
    if cache.len() >= CACHED {
        cache.clear();
    }
    cache.insert(key, Arc::clone(&found));
    found
}

/// A catalog listing can contain hundreds of thousands of entries. Scan
/// it once per distinct reference in this pass, even for an absent name
/// or an incomplete listing. A later publish must see refreshed listings.
#[derive(Default)]
struct ContainerChecks {
    results: HashMap<ContainerKey, Option<&'static str>>,
}

// The language, the optional MongoDB database, and the exact container name.
type ContainerKey = (&'static str, Option<String>, String);

impl ContainerChecks {
    fn lookup(
        &mut self,
        language: &'static str,
        database: Option<String>,
        name: &str,
        check: impl FnOnce() -> Option<&'static str>,
    ) -> Option<&'static str> {
        *self
            .results
            .entry((language, database, name.to_owned()))
            .or_insert_with(check)
    }
}

pub fn diagnostics(q: &Query<'_>) -> Vec<Diagnostic> {
    let mut containers = ContainerChecks::default();
    let mut out = Vec::new();
    for stmt in stmt::all(q) {
        if q.cancel.is_cancelled() {
            break;
        }
        for error in stmt.statement.errors.iter() {
            out.push(Diagnostic {
                range: stmt.absolute(error.range.clone()),
                severity: Severity::Error,
                message: error.message.clone(),
                code: Some("syntax".into()),
            });
        }
        if !stmt.statement.errors.is_empty() {
            continue;
        }
        let found = checked(&stmt);
        out.extend(found.found.iter().map(|d| Diagnostic {
            range: stmt.absolute(d.range.clone()),
            ..d.clone()
        }));
        for (name, range) in &found.names {
            let database = if std::ptr::eq(stmt.language, &mql::LANGUAGE) {
                catalog::mongo_database(&stmt)
            } else {
                None
            };
            if let Some(kind) = containers.lookup(stmt.language.name, database, name, || {
                catalog::unknown_container(q.catalog, &stmt, name)
            }) {
                out.push(Diagnostic {
                    range: stmt.absolute(range.clone()),
                    severity: Severity::Warning,
                    message: format!("no {kind} `{name}` in the cached catalog"),
                    code: Some("catalog".into()),
                });
            }
        }
    }
    out
}

struct Checker<'a, 's> {
    stmt: &'s Stmt<'a>,
    out: Checked,
}

impl<'a> Checker<'a, '_> {
    fn push(&mut self, range: Range<usize>, severity: Severity, message: impl Into<String>, code: &str) {
        self.out.found.push(Diagnostic {
            range,
            severity,
            message: message.into(),
            code: Some(code.into()),
        });
    }

    /// A catalog name the statement uses, to look up on each publish.
    fn name(&mut self, name: String, range: Range<usize>) {
        self.out.names.push((name, range));
    }

    fn text(&self, range: Range<usize>) -> &'a str {
        &self.stmt.text()[range]
    }

    fn guard(&self, text: &str) -> Result<(), String> {
        (self.stmt.language.check)(text)
    }

    fn statement(&mut self) {
        let Some(top) = tree::top(self.stmt.tree()) else {
            return;
        };
        if top.kind() == SHELL {
            if let Some(node) = top.node() {
                self.shell(node);
            }
            return;
        }
        let Some(object) = top.object() else {
            // Not an object: the guard's verdict says so.
            return;
        };
        if self.stmt.language.shell {
            self.command(object);
        } else {
            self.flat(object);
        }
    }

    /// A one-object language: each member checked by the guard alone, then
    /// by the schema.
    fn flat(&mut self, object: NodeAt<'a>) {
        let root = self.stmt.language.root;
        let alone = self.guard("{}").err();
        let members = tree::members(object);
        self.duplicates(&members, "{", "}");
        for member in &members {
            let Some(name) = member.name() else { continue };
            let text = self.text(member.node.range(member.node.item.len()));
            let key = root.key(&name);
            if let Err(reason) = self.guard(&format!("{{{text}}}"))
                && Some(&reason) != alone.as_ref()
            {
                let range = match (key, member.value) {
                    (Some(key), Some(value)) => self.reason_range(key.value, value),
                    _ => member
                        .key
                        .map_or(member.node.range(member.node.item.len()), |k| k.range(k.item.len())),
                };
                self.push(range, Severity::Warning, reason, "guard");
                continue;
            }
            if let (Some(key), Some(value)) = (key, member.value) {
                self.check(key.value, value, 1);
            }
        }
    }

    /// Where to show the guard's reason about a value: in an OData filter,
    /// where the filter goes wrong; elsewhere, the value.
    fn reason_range(&self, shape: Shape, value: Value<'a>) -> Range<usize> {
        if matches!(shape, Shape::Text(Text::Inner(Inner::OData)))
            && let Some(token) = value.token().filter(|_| value.is_string())
        {
            let content = tree::content(token);
            if let Some((range, _)) = odata::problem(self.text(content.clone())) {
                let start = content.start + range.start;
                let end = (content.start + range.end).max(start);
                return start..end;
            }
        }
        value.range()
    }

    /// Keys given twice: the guard reads strict JSON, which refuses them.
    fn duplicates(&mut self, members: &[Member<'a>], open: &str, close: &str) {
        for (index, member) in members.iter().enumerate() {
            let Some(name) = member.name() else { continue };
            let Some(first) = members[..index]
                .iter()
                .find(|m| m.name().as_deref() == Some(name.as_str()))
            else {
                continue;
            };
            let pair = format!(
                "{open}{}, {}{close}",
                self.text(first.node.range(first.node.item.len())),
                self.text(member.node.range(member.node.item.len()))
            );
            let reason = self
                .guard(&pair)
                .err()
                .unwrap_or_else(|| format!("`{name}` is given twice"));
            let range = member
                .key
                .map_or(member.node.range(member.node.item.len()), |k| k.range(k.item.len()));
            self.push(range, Severity::Warning, reason, "guard");
        }
    }

    /// A MongoDB command document.
    fn command(&mut self, object: NodeAt<'a>) {
        let members = tree::members(object);
        let Some(first) = members.first() else { return };
        let first_text = self.text(first.node.range(first.node.item.len()));
        let alone = self.guard(&format!("{{{first_text}}}"));
        let command = first
            .name()
            .and_then(|name| mql::COMMANDS.iter().find(|c| c.name == name));
        let Some(command) = command else {
            if let (Err(reason), Some(key)) = (alone, first.key) {
                self.push(key.range(key.item.len()), Severity::Warning, reason, "guard");
            }
            return;
        };
        if let (Err(reason), Some(value)) = (&alone, first.value)
            && !command.target.allows(kind_of(&value))
        {
            self.push(value.range(), Severity::Warning, reason.clone(), "guard");
        }
        if let Some(value) = first.value
            && command.target.allows(kind_of(&value))
        {
            self.check(command.target, value, 1);
        }
        self.duplicates(&members, "{", "}");
        for member in &members[1..] {
            let (Some(name), Some(value)) = (member.name(), member.value) else {
                continue;
            };
            let option = command.options.iter().find(|k| k.name == name);
            let probe = format!(
                "{{{first_text}, {}}}",
                self.text(member.node.range(member.node.item.len()))
            );
            let found = self.guard(&probe).err();
            match (option, found) {
                (None, Some(reason)) => {
                    let key = member.key.map_or(value.range(), |k| k.range(k.item.len()));
                    self.push(key, Severity::Warning, reason, "guard");
                    continue;
                }
                (Some(option), Some(reason))
                    if !option.value.allows(kind_of(&value)) && Some(&reason) != alone.as_ref().err() =>
                {
                    self.push(value.range(), Severity::Warning, reason, "guard");
                    continue;
                }
                _ => {}
            }
            let Some(option) = option else { continue };
            if name == "pipeline"
                && let Some(list) = value.list()
            {
                self.pipeline(list, |stage| format!("{{{first_text}, \"pipeline\": [{stage}]}}"));
            } else {
                self.check(option.value, value, 1);
            }
        }
    }

    /// A pipeline: each stage checked by the guard alone (through `probe`,
    /// which wraps a stage's text in a statement), then by the schema.
    fn pipeline(&mut self, list: NodeAt<'a>, probe: impl Fn(&str) -> String) {
        for stage in tree::elements(list) {
            let stage_text = self.text(stage.range());
            let reason = self.guard(&probe(stage_text)).err();
            let Some(object) = stage.object() else {
                if let Some(reason) = reason {
                    self.push(stage.range(), Severity::Warning, reason, "guard");
                }
                continue;
            };
            let members = tree::members(object);
            let known = members.len() == 1
                && members[0]
                    .name()
                    .is_some_and(|name| guard::mql::STAGES.contains(&name.as_str()));
            if let (false, Some(reason)) = (known, reason) {
                let range = match members.as_slice() {
                    [only] => only.key.map_or(stage.range(), |k| k.range(k.item.len())),
                    _ => stage.range(),
                };
                self.push(range, Severity::Warning, reason, "guard");
                continue;
            }
            self.check(Shape::Object(&mql::STAGE), stage, 1);
        }
    }

    /// A MongoDB shell command.
    fn shell(&mut self, node: NodeAt<'a>) {
        let shell = tree::shell(node);
        let Some(first) = shell.calls.first() else { return };
        let target = shell.collection().unwrap_or_else(|| "c".into());
        let target = if super::schema::is_identifier(&target) {
            target
        } else {
            "c".into()
        };
        if let (Some(range), Some(name)) = (shell.collection_range(), shell.collection()) {
            self.name(name, range);
        }
        let source = self.stmt.text();
        let arguments_text = |call: &tree::Call<'a>| {
            call.arguments
                .map_or(String::new(), |a| source[a.range(a.item.len())].to_string())
        };
        let method = first.name();
        let main = format!("db.{target}.{method}{}", arguments_text(first));
        let whole_call = if shell.segments.is_empty() {
            format!("db.{method}{}", arguments_text(first))
        } else {
            main.clone()
        };
        if let Err(reason) = self.guard(&whole_call) {
            let known = method == mql::COLLECTION_NAMES.name || mql::METHODS.iter().any(|m| m.name == method);
            let range = if known {
                first
                    .arguments
                    .map_or(first.method.range(first.method.item.len()), |a| a.range(a.item.len()))
            } else {
                first.method.range(first.method.item.len())
            };
            let deeper = known && reason == refused_operator_reason();
            if !deeper {
                self.push(range, Severity::Warning, reason, "guard");
            }
        }
        if let Some(found) = mql::METHODS.iter().find(|m| m.name == method)
            && let Some(arguments) = first.arguments
        {
            for (index, argument) in tree::elements(arguments).into_iter().enumerate() {
                let Some(parameter) = found.parameters.get(index) else {
                    break;
                };
                if !parameter.shape.allows(kind_of(&argument)) && kind_of(&argument) != Kind::Special {
                    continue;
                }
                if method == "aggregate"
                    && let Some(list) = argument.list()
                {
                    self.pipeline(list, |stage| format!("db.{target}.aggregate([{stage}])"));
                } else {
                    self.check(parameter.shape, argument, 1);
                }
            }
        }
        let mut seen: Vec<&str> = Vec::new();
        for call in &shell.calls[1..] {
            let name = call.name();
            let range = call.method.range(call.method.item.len());
            let mut probe = format!("db.{target}.find()");
            if seen.contains(&name) {
                probe.push_str(&format!(".{name}{}", arguments_text(call)));
            }
            probe.push_str(&format!(".{name}{}", arguments_text(call)));
            if method != "find" {
                probe = format!("{main}.{name}{}", arguments_text(call));
            }
            seen.push(name);
            match self.guard(&probe) {
                Err(reason) if reason != refused_operator_reason() => {
                    self.push(range, Severity::Warning, reason, "guard");
                }
                _ => {
                    if let (Some(modifier), Some(arguments)) = (mql::method(name, true), call.arguments)
                        && let (Some(parameter), Some(argument)) =
                            (modifier.parameters.first(), tree::elements(arguments).first())
                    {
                        self.check(parameter.shape, *argument, 1);
                    }
                }
            }
        }
    }

    /// What the schema says about a value.
    fn check(&mut self, shape: Shape, value: Value<'a>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let kind = kind_of(&value);
        if matches!(kind, Kind::Broken | Kind::Special) {
            return;
        }
        if !shape.allows(kind) {
            self.push(
                value.range(),
                Severity::Warning,
                format!("expected {}", shape.describe()),
                "schema",
            );
            return;
        }
        match kind {
            Kind::Object => {
                if let Some(object) = value.object() {
                    self.object(shape, object, depth);
                }
            }
            Kind::List => {
                if let Some(list) = value.list() {
                    self.list(shape, list, depth);
                }
            }
            Kind::String => self.string(shape, value),
            Kind::Integer => self.integer(shape, value),
            _ => {}
        }
    }

    fn integer(&mut self, shape: Shape, value: Value<'a>) {
        let Some(number) = value.text().and_then(|t| t.parse::<i64>().ok()) else {
            return;
        };
        let least = match shape {
            Shape::Integer(least) => Some(least),
            Shape::Either(options) => options.iter().find_map(|s| {
                if let Shape::Integer(least) = s {
                    Some(*least)
                } else {
                    None
                }
            }),
            _ => None,
        };
        if let Some(least) = least
            && number < least
            && !shape.allows(Kind::Number)
        {
            self.push(
                value.range(),
                Severity::Warning,
                format!("expected {}", Shape::Integer(least).describe()),
                "schema",
            );
        }
    }

    fn object(&mut self, shape: Shape, node: NodeAt<'a>, depth: usize) {
        let objects = shape.objects();
        if objects.is_empty() {
            return;
        }
        let members = tree::members(node);
        self.duplicates(&members, "{", "}");
        let single = objects.iter().all(|o| o.single);
        if single && members.len() > 1 {
            let what = objects[0].what;
            for member in &members[1..] {
                let range = member
                    .key
                    .map_or(member.node.range(member.node.item.len()), |k| k.range(k.item.len()));
                self.push(range, Severity::Warning, format!("{what} holds one key"), "schema");
            }
        }
        for member in &members {
            let Some(name) = member.name() else { continue };
            let key_range = member
                .key
                .map_or(member.node.range(member.node.item.len()), |k| k.range(k.item.len()));
            if self.stmt.language.shell && guard::mql::is_refused_operator(&name) {
                self.push(key_range, Severity::Warning, refused_operator_reason(), "guard");
                continue;
            }
            if let Some(key) = objects.iter().find_map(|o| o.key(&name)) {
                if let Some(value) = member.value {
                    self.check(key.value, value, depth + 1);
                }
            } else if name.starts_with('$') && objects.iter().any(|o| o.operators) {
                if !(self.stmt.language.shell && mql::EXTENDED_JSON.iter().any(|k| k.name == name)) {
                    self.push(
                        key_range,
                        Severity::Warning,
                        format!("unknown operator `{name}` in {}", objects[0].what),
                        "schema",
                    );
                }
            } else if let Some(other) = objects.iter().find_map(|o| o.other) {
                if let Some(value) = member.value {
                    self.check(*other.value, value, depth + 1);
                }
            } else {
                self.push(
                    key_range,
                    Severity::Warning,
                    format!("`{name}` is not part of {}", objects[0].what),
                    "schema",
                );
            }
        }
        if let [object] = objects.as_slice() {
            for key in object.keys.iter().filter(|k| k.required) {
                if !members.iter().any(|m| m.name().as_deref() == Some(key.name)) {
                    let open = node.start..node.start + 1;
                    self.push(
                        open,
                        Severity::Warning,
                        format!("`{}` is required in {}", key.name, object.what),
                        "schema",
                    );
                }
            }
        }
    }

    fn list(&mut self, shape: Shape, node: NodeAt<'a>, depth: usize) {
        let items = tree::elements(node);
        let tuple = match shape {
            Shape::Tuple(places) => Some(places),
            Shape::Either(options) => options.iter().find_map(|s| {
                if let Shape::Tuple(places) = s {
                    Some(*places)
                } else {
                    None
                }
            }),
            _ => None,
        };
        if let Some(places) = tuple
            && items.len() > places.len()
        {
            self.push(
                node.range(node.item.len()),
                Severity::Warning,
                format!("expected {}", Shape::Tuple(places).describe()),
                "schema",
            );
            return;
        }
        for (index, item) in items.into_iter().enumerate() {
            let step = tree::Step {
                within: node,
                to: tree::To::Index(index),
            };
            let inner = super::schema::step(shape, &step);
            self.check(inner, item, depth + 1);
        }
    }

    fn string(&mut self, shape: Shape, value: Value<'a>) {
        let Some(token) = value.token() else { return };
        let content = tree::content(token);
        let text = value.string().unwrap_or_default();
        let texts = shape.texts();
        let free = texts.iter().any(|t| !matches!(t, Text::OneOf(_)));
        for found in &texts {
            match found {
                Text::OneOf(words) if !free && !words.iter().any(|w| w.name == text) => {
                    self.push(
                        value.range(),
                        Severity::Warning,
                        format!("expected {}", Shape::Text(*found).describe()),
                        "schema",
                    );
                }
                Text::Container => self.name(text.clone(), content.clone()),
                Text::Inner(Inner::MeiliFilter) => {
                    let raw = self.text(content.clone());
                    if !raw.contains('\\')
                        && let Some((range, message)) = meili::problem(raw)
                    {
                        let start = content.start + range.start;
                        self.push(
                            start..(content.start + range.end).max(start),
                            Severity::Error,
                            message,
                            "filter",
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

/// The guard's reason for an operator it refuses wherever it stands.
fn refused_operator_reason() -> String {
    guard::mql::parse(r#"{"find": "c", "filter": {"$where": "1"}}"#)
        .err()
        .unwrap_or("JavaScript, output and internal operators are refused")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::ContainerChecks;

    #[test]
    fn repeated_references_scan_once_for_both_warning_and_no_warning() {
        let mut checks = ContainerChecks::default();
        for (name, result) in [("missing", Some("collection")), ("present", None)] {
            let mut scans = 0;
            for _ in 0..1000 {
                assert_eq!(
                    checks.lookup("mql", None, name, || {
                        scans += 1;
                        result
                    }),
                    result
                );
            }
            assert_eq!(scans, 1);
        }
    }

    #[test]
    fn container_answers_are_specific_to_database_case_language_and_publish() {
        let mut checks = ContainerChecks::default();
        assert_eq!(checks.lookup("mql", None, "events", || None), None);
        assert_eq!(checks.lookup("mql", Some("a".into()), "events", || None), None);
        let missing = Some("collection");
        assert_eq!(checks.lookup("mql", Some("b".into()), "events", || missing), missing);
        assert_eq!(checks.lookup("mql", None, "Events", || missing), missing);
        assert_eq!(checks.lookup("firestore", None, "events", || missing), missing);
        assert_eq!(
            ContainerChecks::default().lookup("mql", None, "events", || missing),
            missing
        );
    }
}
