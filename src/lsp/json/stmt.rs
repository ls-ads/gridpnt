//! A statement as the JSON engine reads it: the analysed statement, its
//! language's schema, and the shape at a place in it.

use std::ops::Range;

use super::lang::{self, Language, mql};
use super::parser::{self, Syntax};
use super::schema::{self, Shape};
use super::tree::{self, NodeAt, Spot, To};
use crate::guard::QueryLanguage;
use crate::lsp::analysis::Statement;
use crate::lsp::service::Query;
use crate::lsp::syntax::{At, Node};

/// One statement of a JSON language.
#[derive(Clone, Copy)]
pub struct Stmt<'a> {
    pub language: &'static Language,
    pub statement: &'a Statement,
    pub syntax: Syntax,
}

impl<'a> Stmt<'a> {
    pub fn new(language: &'static Language, statement: &'a Statement) -> Stmt<'a> {
        Stmt {
            language,
            statement,
            syntax: parser::syntax_of(&statement.text, language.shell),
        }
    }

    pub fn text(&self) -> &'a str {
        &self.statement.text
    }

    /// Where the statement starts in the document.
    pub fn start(&self) -> usize {
        self.statement.range.start
    }

    pub fn tree(&self) -> &'a Node {
        &self.statement.tree
    }

    pub fn root(&self) -> NodeAt<'a> {
        At {
            item: &*self.statement.tree,
            start: 0,
        }
    }

    /// A range in the statement as a range in the document.
    pub fn absolute(&self, range: Range<usize>) -> Range<usize> {
        range.start + self.start()..range.end + self.start()
    }
}

/// The JSON language of a query's document, if it has one.
pub fn language_of(q: &Query<'_>) -> Option<&'static Language> {
    lang::of(q.context.dialect.language)
}

/// Whether a statement is read by the JSON engine: always in a JSON
/// language, and in Solr when it is a JSON request.
pub fn is_json(language: QueryLanguage, text: &str) -> bool {
    language != QueryLanguage::Solr || crate::guard::solr::is_json(text)
}

/// The JSON statement around `offset`, if there is one.
pub fn at<'a>(q: &'a Query<'_>, offset: usize) -> Option<Stmt<'a>> {
    let language = language_of(q)?;
    let statement = q.analysis.statement_at(q.text(), offset)?;
    is_json(q.context.dialect.language, &statement.text).then(|| Stmt::new(language, statement))
}

/// Every JSON statement of the document.
pub fn all<'a>(q: &'a Query<'_>) -> Vec<Stmt<'a>> {
    let Some(language) = language_of(q) else {
        return Vec::new();
    };
    q.analysis
        .statements
        .iter()
        .filter(|statement| is_json(q.context.dialect.language, &statement.text))
        .map(|statement| Stmt::new(language, statement))
        .collect()
}

/// The shape at the end of a spot's steps: the value being written, or
/// the object whose key is being written.
pub fn shape_at(language: &Language, spot: &Spot<'_>) -> Shape {
    let steps = &spot.steps[..];
    match &spot.call {
        Some(call) if call.method.is_empty() => Shape::Any,
        Some(call) => {
            let Some(method) = mql::method(&call.method, call.modifier) else {
                return Shape::Any;
            };
            let Some((first, rest)) = steps.split_first() else {
                return Shape::Any;
            };
            let To::Index(index) = first.to else {
                return Shape::Any;
            };
            let shape = method.parameters.get(index).map_or(Shape::Any, |p| p.shape);
            schema::resolve(shape, rest)
        }
        None => schema::resolve(language.root, steps),
    }
}

/// The value of the member called `name` in the statement's top object.
pub fn top_string(stmt: &Stmt<'_>, name: &str) -> Option<String> {
    let object = tree::top(stmt.tree())?.object()?;
    tree::member_named(object, name)?.value?.string()
}
