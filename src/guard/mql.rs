//! MongoDB inputs are data. The shell grammar builds the same ordered command
//! document as Extended JSON, so the guard can inspect both in one place.

pub(crate) mod literals;
mod parser;

use super::{Kind, Verdict};
use crate::backend::mongodb::bson::{Bson, Document, doc};
use parser::Parser;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(PartialEq)]
pub(crate) enum Output {
    Documents,
    CollectionNames,
    CountDocuments,
}
pub(crate) struct Command {
    pub body: Document,
    pub output: Output,
}

// The allowlists below are data so that the language server offers exactly
// what this guard accepts (EDIT-005): it reads the same lists.

/// The read commands a command document may name (its first key), each
/// with the options it takes.
pub(crate) const COMMANDS: &[(&str, &[&str])] = &[
    (
        "find",
        &[
            "filter",
            "projection",
            "sort",
            "skip",
            "limit",
            "hint",
            "collation",
            "let",
        ],
    ),
    ("aggregate", &["pipeline", "cursor", "hint", "collation", "let"]),
    ("count", &["query", "skip", "limit", "hint", "collation"]),
    ("distinct", &["key", "query", "collation"]),
    (
        "listCollections",
        &["filter", "nameOnly", "authorizedCollections", "cursor"],
    ),
    ("listIndexes", &["cursor"]),
    ("dbStats", &["scale", "freeStorage"]),
    ("collStats", &["scale"]),
];

/// The key with which a command document names its database.
pub(crate) const DATABASE_KEY: &str = "$db";

/// Pipeline stages that only read. `$facet`, `$lookup` and `$unionWith`
/// hold pipelines of their own, which are checked the same way.
pub(crate) const STAGES: &[&str] = &[
    "$match",
    "$project",
    "$addFields",
    "$set",
    "$unset",
    "$group",
    "$sort",
    "$limit",
    "$skip",
    "$unwind",
    "$graphLookup",
    "$bucket",
    "$bucketAuto",
    "$count",
    "$sortByCount",
    "$sample",
    "$replaceRoot",
    "$replaceWith",
    "$densify",
    "$fill",
    "$setWindowFields",
    "$geoNear",
    "$redact",
    "$facet",
    "$lookup",
    "$unionWith",
];

/// Operators refused wherever they stand, in any case: they run
/// JavaScript, write output, or reach MongoDB's internals.
pub(crate) const REFUSED_OPERATORS: &[&str] = &[
    "$where",
    "$function",
    "$accumulator",
    "$code",
    "$scope",
    "mapreduce",
    "$mapreduce",
    "$out",
    "$merge",
];

/// Prefixes of MongoDB's internal operators, refused as written.
pub(crate) const REFUSED_PREFIXES: &[&str] = &["$_", "$internal"];

/// The shell methods a collection may be read with.
pub(crate) const SHELL_METHODS: &[&str] = &["find", "aggregate", "countDocuments", "distinct"];

/// The one shell method of `db` itself.
pub(crate) const COLLECTION_NAMES: &str = "getCollectionNames";

/// The methods that may follow `find(...)`, each at most once.
pub(crate) const FIND_MODIFIERS: &[&str] = &["sort", "projection", "limit", "skip"];

/// Whether `key` is an operator refused wherever it stands.
pub(crate) fn is_refused_operator(key: &str) -> bool {
    REFUSED_OPERATORS.contains(&key.to_ascii_lowercase().as_str())
        || REFUSED_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

pub(crate) fn parse(text: &str) -> Result<Command> {
    let mut p = Parser::new(text)?;
    let command = if p.shell {
        shell(&mut p)?
    } else {
        Command {
            body: p.document(0)?,
            output: Output::Documents,
        }
    };
    if !p.rest.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
        return Err("unexpected text after MQL command");
    }
    check(&command.body)?;
    Ok(command)
}

fn shell(p: &mut Parser<'_>) -> Result<Command> {
    if p.ident()? != "db" {
        return Err("expected db or a command document");
    }
    p.expect('.')?;
    let mut collection = p.ident()?.to_owned();
    if collection == COLLECTION_NAMES && !p.rest.trim_start().starts_with('.') {
        if !p.args(0)?.is_empty() {
            return Err("getCollectionNames takes no arguments");
        }
        return Ok(Command {
            body: doc!("listCollections" => 1,"nameOnly" => true,"authorizedCollections" => true),
            output: Output::CollectionNames,
        });
    }
    p.expect('.')?;
    let mut op = p.ident()?;
    while p.eat('.') {
        collection.push('.');
        collection.push_str(op);
        op = p.ident()?;
    }
    let args = p.args(0)?;
    if !SHELL_METHODS.contains(&op) {
        return Err("unsupported MongoDB call or arguments");
    }
    let mut output = Output::Documents;
    let body = match (op, args.as_slice()) {
        ("find", [] | [Bson::Doc(_)] | [Bson::Doc(_), Bson::Doc(_)]) => {
            let mut cmd = doc!("find" => collection);
            for (key, value) in ["filter", "projection"].into_iter().zip(args) {
                cmd.push(key, value);
            }
            while p.eat('.') {
                let key = p.ident()?;
                let mut args = p.args(0)?;
                if args.len() != 1 || cmd.get(key).is_some() {
                    return Err("invalid or repeated find modifier");
                }
                if !FIND_MODIFIERS.contains(&key) {
                    return Err("unsupported find modifier");
                }
                let val = args.remove(0);
                match (key, &val) {
                    ("limit" | "skip", v) if v.integer().is_some_and(|n| n >= 0) => {}
                    ("sort" | "projection", Bson::Doc(_)) => {}
                    _ => return Err("unsupported find modifier"),
                }
                cmd.push(key, val);
            }
            cmd
        }
        ("aggregate", [Bson::Array(_)]) => {
            doc!("aggregate" => collection, "pipeline" => args.into_iter().next().ok_or("missing pipeline")?)
        }
        ("countDocuments", [] | [Bson::Doc(_)]) => {
            let filter = args.into_iter().next().unwrap_or_else(|| doc!().into());
            let pipeline = vec![doc!("$match" => filter).into(), doc!("$count" => "n").into()];
            output = Output::CountDocuments;
            doc!("aggregate" => collection,"pipeline" => Bson::Array(pipeline))
        }
        ("distinct", [Bson::String(_)] | [Bson::String(_), Bson::Doc(_)]) => {
            let mut cmd = doc!("distinct" => collection);
            for (k, v) in ["key", "query"].into_iter().zip(args) {
                cmd.push(k, v);
            }
            cmd
        }
        _ => return Err("unsupported MongoDB call or arguments"),
    };
    Ok(Command { body, output })
}

fn check(d: &Document) -> Result<()> {
    let name = d.name();
    let Some(&(_, keys)) = COMMANDS.iter().find(|(command, _)| *command == name) else {
        return Err("unrecognized MongoDB read command");
    };
    let target = d.get(name).ok_or("missing command")?;
    let valid = if matches!(name, "dbStats" | "listCollections") {
        target.integer() == Some(1)
    } else {
        target.text().is_some_and(|s| !s.is_empty() && !s.contains('\0'))
    };
    if !valid {
        return Err("invalid MongoDB command target");
    }
    for (k, v) in d.0.iter().skip(1) {
        if k == DATABASE_KEY {
            if !v
                .text()
                .is_some_and(|s| !s.is_empty() && !s.contains(['\0', '.', '/', '\\']))
            {
                return Err("invalid database name");
            }
            continue;
        }
        if !keys.contains(&k.as_str()) {
            return Err("unsupported MongoDB command option");
        }
        match k.as_str() {
            "cursor" if !v.document().is_some_and(|d| d.0.is_empty()) => return Err("gridpnt sets cursor options"),
            "filter" | "query" | "projection" | "sort" | "collation" | "let" if v.document().is_none() => {
                return Err("expected document");
            }
            "skip" | "limit" if !v.integer().is_some_and(|i| i >= 0) => return Err("expected a nonnegative integer"),
            _ => {}
        }
        safe_value(v)?;
    }
    if name == "aggregate" {
        pipeline(d.get("pipeline").ok_or("aggregate needs a pipeline")?)?;
    }
    if name == "distinct" && d.text("key").is_none() {
        return Err("distinct needs a field name");
    }
    Ok(())
}

fn safe_value(value: &Bson) -> Result<()> {
    match value {
        Bson::Doc(doc) => {
            for (key, value) in &doc.0 {
                if is_refused_operator(key) {
                    return Err("JavaScript, output and internal operators are refused");
                }
                safe_value(value)?;
            }
        }
        Bson::Array(items) => {
            for v in items {
                safe_value(v)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn pipeline(value: &Bson) -> Result<()> {
    let stages = value.array().ok_or("expected a pipeline array")?;
    for stage in stages {
        let stage = stage.document().ok_or("expected a stage document")?;
        let [(name, argument)] = stage.0.as_slice() else {
            return Err("each stage needs exactly one operator");
        };
        match name.as_str() {
            "$facet" => {
                for (_, sub) in &argument.document().ok_or("expected facet pipelines")?.0 {
                    pipeline(sub)?;
                }
            }
            "$unionWith" if argument.text().is_some() => {}
            "$lookup" | "$unionWith" => {
                let spec = argument.document().ok_or("expected join document")?;
                if let Some(sub) = spec.get("pipeline") {
                    pipeline(sub)?;
                }
            }
            stage if STAGES.contains(&stage) => {}
            _ => return Err("unrecognized read-only pipeline stage"),
        }
    }
    Ok(())
}

/// Promoting an expression to the result root can turn stored data into headers.
/// The privacy boundary substitutes positional names for those results.
pub(crate) fn has_computed_headers(text: &str) -> bool {
    fn computed(stages: &[Bson]) -> bool {
        stages
            .iter()
            .filter_map(Bson::document)
            .any(|stage| match stage.name() {
                "$replaceRoot" | "$replaceWith" => true,
                "$unionWith" => stage
                    .get("$unionWith")
                    .and_then(Bson::document)
                    .and_then(|spec| spec.get("pipeline"))
                    .and_then(Bson::array)
                    .is_some_and(computed),
                _ => false,
            })
    }
    parse(text).map_or(true, |cmd| {
        cmd.body.get("pipeline").and_then(Bson::array).is_some_and(computed)
    })
}
