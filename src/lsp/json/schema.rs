//! What may stand where in a JSON language. (EDIT-005, D-052)
//!
//! A language's schema is static data: shapes for values, keys with their
//! documentation, words a string may say. The names in it are the names
//! its guard allows (see each language's parity test), so completion
//! never offers what the guard would refuse.

use super::tree::{NodeAt, Step, To, Value, members};

/// What a value may be.
#[derive(Debug, Clone, Copy)]
pub enum Shape {
    /// Anything at all.
    Any,
    /// A string, and what it says.
    Text(Text),
    /// A whole number of at least this.
    Integer(i64),
    /// Any number.
    Number,
    Boolean,
    Null,
    Object(&'static Object),
    /// A list whose items all have this shape.
    List(&'static Shape),
    /// A list with one shape per place, such as `[field, operator, value]`;
    /// the places past the first are optional.
    Tuple(&'static [Shape]),
    /// Any of these.
    Either(&'static [Shape]),
    /// A command document: its first key names the command, which decides
    /// the keys after it (MongoDB).
    Command(&'static [Command]),
}

/// An object's keys.
#[derive(Debug)]
pub struct Object {
    /// What one of these is called, for messages: "a Mango query".
    pub what: &'static str,
    pub keys: &'static [Key],
    /// Keys the user names, such as field names, and their values.
    pub other: Option<Other>,
    /// Exactly one key: a pipeline stage, a query parser, a typed value.
    pub single: bool,
    /// Whether a key starting with `$` must be one of `keys`, as operators
    /// must be in MongoDB and CouchDB, even where other names are free.
    pub operators: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Other {
    pub names: Names,
    pub value: &'static Shape,
}

/// Where the names of an object's other keys come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Names {
    /// The user's own: output fields, facet names, variables.
    Free,
    /// The fields of what the statement reads.
    Fields,
}

#[derive(Debug, Clone, Copy)]
pub struct Key {
    pub name: &'static str,
    pub value: Shape,
    /// Markdown: what it does, briefly.
    pub doc: &'static str,
    pub required: bool,
}

/// What a string says.
#[derive(Debug, Clone, Copy)]
pub enum Text {
    Free,
    /// One of these words.
    OneOf(&'static [Word]),
    /// A name at the top of the catalog: a collection, a table, an index,
    /// a database, a key prefix.
    Container,
    /// A field of what the statement reads.
    Field,
    /// A field of the collection the object's `from` names, as in
    /// `$lookup`'s `foreignField`.
    ForeignField,
    /// A database of the catalog, as MongoDB's `$db` names one.
    Database,
    /// A small language of its own inside the string.
    Inner(Inner),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inner {
    /// A MongoDB aggregation expression: `$field` or `$$variable`.
    Path,
    /// Azure Table's OData filter.
    OData,
    /// A Meilisearch filter.
    MeiliFilter,
    /// A Meilisearch sort rule, `field:asc`.
    MeiliSort,
    /// A Solr query string, which may start with `{!parser ...}`.
    SolrQuery,
    /// A Solr sort, `field asc, other desc`.
    SolrSort,
    /// A Solr field list, `id,name,[docid]`.
    SolrFields,
    /// RTDB's `orderBy`: `$key`, `$value`, `$priority` or a child path.
    RtdbOrder,
}

#[derive(Debug, Clone, Copy)]
pub struct Word {
    pub name: &'static str,
    pub doc: &'static str,
}

/// One MongoDB command a command document may name.
#[derive(Debug)]
pub struct Command {
    pub name: &'static str,
    pub target: Shape,
    pub doc: &'static str,
    pub options: &'static [Key],
}

impl Object {
    pub fn key(&self, name: &str) -> Option<&'static Key> {
        // `keys` is `'static`, so what it holds is too.
        let keys: &'static [Key] = self.keys;
        keys.iter().find(|key| key.name == name)
    }
}

impl Shape {
    /// The objects this shape may be. Where there are several (an
    /// accumulator, or a window function), a key known to any of them is
    /// known.
    pub fn objects(self) -> Vec<&'static Object> {
        match self {
            Shape::Object(object) => vec![object],
            Shape::Either(options) => options.iter().flat_map(|shape| shape.objects()).collect(),
            _ => Vec::new(),
        }
    }

    /// This shape's first object, if it is or may be one.
    pub fn object(self) -> Option<&'static Object> {
        self.objects().into_iter().next()
    }

    /// The key `name` of any of this shape's objects.
    pub fn key(self, name: &str) -> Option<&'static Key> {
        self.objects().into_iter().find_map(|object| object.key(name))
    }

    /// The commands, if this is or may be a command document.
    pub fn commands(self) -> Option<&'static [Command]> {
        match self {
            Shape::Command(commands) => Some(commands),
            Shape::Either(options) => options.iter().find_map(|shape| shape.commands()),
            _ => None,
        }
    }

    /// The shape of a list's items, if this is or may be a list.
    fn item(self, index: usize) -> Option<Shape> {
        match self {
            Shape::List(item) => Some(*item),
            Shape::Tuple(items) => Some(items.get(index).copied().unwrap_or(Shape::Any)),
            Shape::Either(options) => options.iter().find_map(|shape| shape.item(index)),
            _ => None,
        }
    }

    /// The texts this shape allows, alternatives included.
    pub fn texts(self) -> Vec<Text> {
        match self {
            Shape::Text(text) => vec![text],
            Shape::Either(options) => options.iter().flat_map(|shape| shape.texts()).collect(),
            _ => Vec::new(),
        }
    }

    /// Whether this shape allows `kind` of value.
    pub fn allows(self, kind: Kind) -> bool {
        match self {
            Shape::Any => true,
            Shape::Text(_) => kind == Kind::String,
            Shape::Integer(_) => kind == Kind::Integer,
            Shape::Number => matches!(kind, Kind::Integer | Kind::Number),
            Shape::Boolean => kind == Kind::Boolean,
            Shape::Null => kind == Kind::Null,
            Shape::Object(_) | Shape::Command(_) => kind == Kind::Object,
            Shape::List(_) | Shape::Tuple(_) => kind == Kind::List,
            Shape::Either(options) => options.iter().any(|shape| shape.allows(kind)),
        }
    }

    /// Plain words for what this shape takes, for hover and messages.
    pub fn describe(self) -> String {
        self.describe_within(2)
    }

    /// `describe`, looking at most `depth` lists deep: an expression may
    /// be a list of expressions, and words must end.
    fn describe_within(self, depth: usize) -> String {
        match self {
            Shape::List(_) | Shape::Tuple(_) if depth == 0 => "a list".into(),
            Shape::Any => "any value".into(),
            Shape::Text(Text::OneOf(words)) => {
                let names: Vec<String> = words.iter().map(|w| format!("`\"{}\"`", w.name)).collect();
                format!("one of {}", names.join(", "))
            }
            Shape::Text(Text::Container) => "a name from the catalog".into(),
            Shape::Text(Text::Field) => "a field name".into(),
            Shape::Text(Text::ForeignField) => "a field of the collection `from` names".into(),
            Shape::Text(Text::Database) => "a database's name".into(),
            Shape::Text(Text::Inner(Inner::Path)) => "an expression such as `\"$field\"`".into(),
            Shape::Text(Text::Inner(Inner::OData)) => "an OData filter".into(),
            Shape::Text(Text::Inner(Inner::MeiliFilter)) => "a filter expression".into(),
            Shape::Text(_) => "a string".into(),
            Shape::Integer(0) => "a whole number, 0 or more".into(),
            Shape::Integer(least) if least == i64::MIN => "a whole number".into(),
            Shape::Integer(least) => format!("a whole number, {least} or more"),
            Shape::Number => "a number".into(),
            Shape::Boolean => "`true` or `false`".into(),
            Shape::Null => "`null`".into(),
            Shape::Object(object) if object.single => format!("{} (an object with one key)", object.what),
            Shape::Object(object) => object.what.into(),
            Shape::Command(_) => "a command document".into(),
            Shape::List(item) => format!("a list of {}", plural(item.describe_within(depth - 1))),
            Shape::Tuple(items) => format!(
                "a list: [{}]",
                items
                    .iter()
                    .map(|s| s.describe_within(depth - 1))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Shape::Either(options) => {
                let mut parts: Vec<String> = Vec::new();
                for option in options.iter() {
                    let part = option.describe_within(depth);
                    if !parts.contains(&part) {
                        parts.push(part);
                    }
                }
                parts.join(", or ")
            }
        }
    }
}

/// "a string" becomes "strings" for "a list of strings".
fn plural(single: String) -> String {
    let Some(rest) = single.strip_prefix("a ").or_else(|| single.strip_prefix("an ")) else {
        return single;
    };
    match rest.split_once(' ') {
        Some((noun, tail)) => format!("{noun}s {tail}"),
        None => format!("{rest}s"),
    }
}

/// The kinds of value the tree tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    String,
    Integer,
    Number,
    Boolean,
    Null,
    Object,
    List,
    /// A regular expression or a constructor call (MongoDB's shell form).
    Special,
    /// Something the parser could not read.
    Broken,
}

/// The kind of a value in the tree.
pub fn kind_of(value: &Value<'_>) -> Kind {
    use super::lexer::{ARRAY, CONSTRUCTION, LITERAL, OBJECT, REGEX};
    use crate::lsp::syntax::SyntaxKind;
    match value.kind() {
        OBJECT => Kind::Object,
        ARRAY => Kind::List,
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED => Kind::String,
        SyntaxKind::NUMBER => {
            let text = value.text().unwrap_or("");
            if text.contains(['.', 'e', 'E']) {
                Kind::Number
            } else {
                Kind::Integer
            }
        }
        LITERAL => match value.text() {
            Some("null") => Kind::Null,
            _ => Kind::Boolean,
        },
        REGEX | CONSTRUCTION => Kind::Special,
        _ => Kind::Broken,
    }
}

/// The shape one step down from `shape`.
pub fn step(shape: Shape, step: &Step<'_>) -> Shape {
    match step.to {
        To::Key(name) => key_shape(shape, step.within, name),
        To::Index(index) => shape.item(index).unwrap_or(Shape::Any),
    }
}

/// The shape of the value of `name` in `object` (a node of the tree),
/// which `shape` describes.
pub fn key_shape(shape: Shape, object: NodeAt<'_>, name: &str) -> Shape {
    if let Some(commands) = shape.commands() {
        return command_key(commands, object, name);
    }
    if let Some(key) = shape.key(name) {
        return key.value;
    }
    shape
        .objects()
        .into_iter()
        .find_map(|object| object.other)
        .map_or(Shape::Any, |other| *other.value)
}

/// The command a command document names: its first key.
pub fn command_of<'c>(commands: &'c [Command], object: NodeAt<'_>) -> Option<&'c Command> {
    let first = members(object).into_iter().next()?.name()?;
    commands.iter().find(|command| command.name == first)
}

fn command_key(commands: &[Command], object: NodeAt<'_>, name: &str) -> Shape {
    let first = members(object).into_iter().next().and_then(|m| m.name());
    if first.as_deref() == Some(name) {
        return commands
            .iter()
            .find(|command| command.name == name)
            .map_or(Shape::Any, |command| command.target);
    }
    command_of(commands, object)
        .and_then(|command| command.options.iter().find(|key| key.name == name))
        .map_or(Shape::Any, |key| key.value)
}

/// The shape at the end of `steps`, from `root`.
pub fn resolve(root: Shape, steps: &[Step<'_>]) -> Shape {
    steps.iter().fold(root, |shape, next| step(shape, next))
}

/// Whether `name` can be written as a bare key in MongoDB's shell form.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

#[cfg(test)]
mod tests {
    use super::*;

    static PAIR: Shape = Shape::Tuple(&[Shape::Text(Text::Field), Shape::Integer(0)]);

    #[test]
    fn shapes_describe_themselves_in_plain_words() {
        assert_eq!(Shape::List(&Shape::Text(Text::Free)).describe(), "a list of strings");
        assert_eq!(Shape::Integer(1).describe(), "a whole number, 1 or more");
        assert_eq!(
            Shape::Either(&[Shape::Text(Text::Free), Shape::Null]).describe(),
            "a string, or `null`"
        );
        assert_eq!(PAIR.describe(), "a list: [a field name, a whole number, 0 or more]");
        assert!(Shape::Number.allows(Kind::Integer));
        assert!(!Shape::Integer(0).allows(Kind::Number));
    }

    #[test]
    fn identifiers_are_what_the_shell_reads_bare() {
        assert!(is_identifier("$match"));
        assert!(is_identifier("_id"));
        assert!(!is_identifier("first name"));
        assert!(!is_identifier("a-b"));
        assert!(!is_identifier("1a"));
    }
}
